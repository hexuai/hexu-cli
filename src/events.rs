use super::*;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
};
use ws::{Frame, Session};

const LEGACY_EVENTS: &[&str] = &[
    "project.update",
    "providers_snapshot_update",
    "agent_attention_required",
    "agent_permission_request",
    "agent_permission_resolved",
    "checkout_status_update",
    "script_status_update",
    "workspace_setup_progress",
    "agent.provider_subagents.update",
    "agent.background_work.update",
    "terminal_attention_required",
    "plugin.notification",
    "status.server_info",
    "status.daemon_config_changed",
    "status.plugin_catalog_changed",
    "status.plugin_settings_changed",
    "activity_log",
];

fn parse_u64_opt(c: &Cli, key: &str) -> Result<Option<u64>> {
    let Some(raw) = c.get(key) else {
        return Ok(None);
    };
    raw.parse::<u64>()
        .map(Some)
        .map_err(|_| usage(format!("--{key} needs a nonnegative integer")))
}

fn format_timestamp_ms(ms: i64) -> String {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| ms.to_string())
}

fn format_source(source: &Json) -> String {
    let kind = source.s("kind");
    let plugin_id = source.s("pluginId");
    if kind == "plugin" && !plugin_id.is_empty() {
        format!("plugin:{plugin_id}")
    } else if !kind.is_empty() {
        kind.to_owned()
    } else {
        "daemon".to_owned()
    }
}

fn format_event_line(event: &Json) -> String {
    let seq = event["seq"].as_u64().unwrap_or(0);
    let ts = event["occurredAtMs"]
        .as_i64()
        .map(format_timestamp_ms)
        .unwrap_or_else(ws::now);
    let topic = event.s("topic");
    let src = format_source(&event["source"]);
    let mut meta = Vec::new();
    if !event.s("workspaceId").is_empty() {
        meta.push(format!("workspace={}", event.s("workspaceId")));
    }
    if !event.s("agentId").is_empty() {
        meta.push(format!("agent={}", event.s("agentId")));
    }
    let payload_str = serde_json::to_string(&event["payload"]).unwrap_or_else(|_| "{}".into());
    let clipped = if payload_str.chars().count() > 160 {
        format!("{}...", payload_str.chars().take(157).collect::<String>())
    } else {
        payload_str
    };
    if meta.is_empty() {
        format!("#{seq} {ts} [{src}] {topic} {clipped}")
    } else {
        format!("#{seq} {ts} [{src}] {topic} {} {clipped}", meta.join(" "))
    }
}

fn format_lag_line(lagged: &Json) -> String {
    let reason = lagged.s("reason");
    let dropped = lagged["dropped"].as_u64().unwrap_or(0);
    let next_seq = lagged["nextSeq"].as_u64().unwrap_or(0);
    let epoch = lagged.s("busEpoch");
    format!(
        "[lagged] reason={} dropped={dropped} nextSeq={next_seq} resyncRequired=true epoch={epoch}",
        if reason.is_empty() { "unknown" } else { reason }
    )
}

fn run_topics(c: &Cli, p: &Paths) -> Result {
    let mut s = Session::connect(c, p, true)?;
    let resp = s.request_dot("events.catalog", json!({}))?;
    let ring = &resp["ring"];
    let topics = resp.arr("topics");
    let mut lines = Vec::new();
    lines.push(format!(
        "busEpoch={} ring={}..{} ({}/{}) subscriptions={}",
        resp.s("busEpoch"),
        ring["oldestSeq"].as_u64().unwrap_or(0),
        ring["latestSeq"].as_u64().unwrap_or(0),
        ring["buffered"].as_u64().unwrap_or(0),
        ring["capacity"].as_u64().unwrap_or(0),
        resp["activeSubscriptions"].as_u64().unwrap_or(0),
    ));
    for item in topics {
        let pubs: Vec<&str> = item
            .arr("publishers")
            .iter()
            .filter_map(Json::as_str)
            .collect();
        lines.push(format!(
            "  {:<30} v{}  subs={:<3} count={:<6} publishers={}",
            item.s("topic"),
            item["schemaVersion"].as_u64().unwrap_or(1),
            item["activeSubscribers"].as_u64().unwrap_or(0),
            item["publishedCount"].as_u64().unwrap_or(0),
            pubs.join(",")
        ));
    }
    let out = json!({
        "busEpoch": resp["busEpoch"],
        "topics": resp["topics"],
        "ring": resp["ring"],
        "activeSubscriptions": resp["activeSubscriptions"],
    });
    c.write_output(out, lines.join("\n"))?;
    Ok(())
}

fn run_list(c: &Cli, p: &Paths) -> Result {
    let mut body = json!({});
    if let Some(pattern) = c.get("pattern").filter(|v| !v.trim().is_empty()) {
        body["pattern"] = json!(pattern.trim());
    }
    if let Some(since) = parse_u64_opt(c, "since")? {
        body["sinceSeq"] = json!(since);
    }
    if let Some(limit) = parse_u64_opt(c, "limit")? {
        if limit == 0 {
            return Err(usage("--limit needs a positive integer"));
        }
        body["limit"] = json!(limit);
    }
    if let Some(ws) = c.get("workspace").filter(|v| !v.trim().is_empty()) {
        body["workspaceId"] = json!(ws.trim());
    }
    if let Some(agent) = c.get("agent").filter(|v| !v.trim().is_empty()) {
        body["agentId"] = json!(agent.trim());
    }

    let mut s = Session::connect(c, p, true)?;
    let resp = s.request_dot("events.list", body)?;

    let mut lines = Vec::new();
    if resp["lagged"].is_object() {
        lines.push(format_lag_line(&resp["lagged"]));
    }
    for ev in resp.arr("events") {
        lines.push(format_event_line(ev));
    }
    if lines.is_empty() {
        lines.push("No matching events.".into());
    }
    let out = json!({
        "busEpoch": resp["busEpoch"],
        "scopeFilterFingerprint": resp["scopeFilterFingerprint"],
        "events": resp["events"],
        "ring": resp["ring"],
        "lagged": resp["lagged"],
    });
    c.write_output(out, lines.join("\n"))?;
    Ok(())
}

fn run_emit(c: &Cli, p: &Paths) -> Result {
    let topic = c.arg("topic").trim();
    if topic.is_empty() {
        return Err(usage("events emit requires <topic>"));
    }
    let raw_payload = c.arg("payload");
    let payload: Json = serde_json::from_str(raw_payload)
        .map_err(|e| usage(format!("invalid JSON payload for events emit: {e}")))?;
    let mut body = json!({
        "topic": topic,
        "payload": payload,
    });
    if let Some(ws) = c.get("workspace").filter(|v| !v.trim().is_empty()) {
        body["workspaceId"] = json!(ws.trim());
    }
    if let Some(agent) = c.get("agent").filter(|v| !v.trim().is_empty()) {
        body["agentId"] = json!(agent.trim());
    }

    let mut s = Session::connect(c, p, true)?;
    let resp = s.request_dot("events.emit", body)?;
    let event = &resp["event"];
    let line = format_event_line(event);
    c.write_output(json!({"event": event}), line)?;
    Ok(())
}

fn run_tail(c: &Cli, p: &Paths) -> Result {
    static STOP: AtomicBool = AtomicBool::new(false);
    STOP.store(false, Ordering::Relaxed);
    let _ = ctrlc::set_handler(|| STOP.store(true, Ordering::Relaxed));

    let mut s = Session::connect(c, p, true)?;
    if (c.has("type") || !s.events_bus) && c.get("pattern").is_none() && c.get("since").is_none() {
        return run_legacy_with_session(c, s, &STOP);
    }

    let mut body = json!({});
    let pattern = c
        .get("pattern")
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .unwrap_or(">");
    body["pattern"] = json!(pattern);
    if let Some(since) = parse_u64_opt(c, "since")? {
        body["sinceSeq"] = json!(since);
    }
    if let Some(ws) = c.get("workspace").filter(|v| !v.trim().is_empty()) {
        body["workspaceId"] = json!(ws.trim());
    }
    if let Some(agent) = c.get("agent").filter(|v| !v.trim().is_empty()) {
        body["agentId"] = json!(agent.trim());
    }

    let sub = s.request_dot("events.subscribe", body)?;
    let sub_id = sub.s("subscriptionId").to_owned();

    // Pure push loop with short socket read timeout only to observe Ctrl-C cleanly (0.00 Hz daemon idle).
    while !STOP.load(Ordering::Relaxed) {
        let j = match s.next(Duration::from_millis(200)) {
            Ok(Frame::Json(j)) => j,
            Ok(Frame::Closed) => {
                c.note("the daemon closed the connection; run hexu events tail again to resume");
                break;
            }
            Err(e) => return Err(e),
            _ => continue,
        };
        let msg_type = j.s("type");
        let payload = &j["payload"];
        if payload.s("subscriptionId") != sub_id {
            continue;
        }
        if msg_type == "events.event" {
            let event = payload["event"].clone();
            let text = format_event_line(&event);
            match c.write_output(event, text) {
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break,
                result => result?,
            }
        } else if msg_type == "events.control" {
            let control = payload.clone();
            let text = format_lag_line(&control);
            match c.write_output(control, text) {
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break,
                result => result?,
            }
        }
    }

    if !sub_id.is_empty() {
        let _ = s.request_dot("events.unsubscribe", json!({"subscriptionId": sub_id}));
    }
    Ok(())
}

// ============================================================================
// Legacy `hexu events --type ...` stream support
// ============================================================================

fn category(t: &str) -> &'static str {
    if t.starts_with("agent") || t.contains(".agent.") {
        "agent"
    } else if t.starts_with("terminal") {
        "terminal"
    } else if t.starts_with("workspace")
        || matches!(
            t,
            "project.update" | "checkout_status_update" | "script_status_update"
        )
    {
        "workspace"
    } else if t.starts_with("plugin.") {
        "plugin"
    } else if t.starts_with("status")
        || t.starts_with("daemon.")
        || matches!(t, "providers_snapshot_update" | "activity_log")
    {
        "daemon"
    } else {
        "other"
    }
}

fn first<'a>(values: &[&'a str]) -> Option<&'a str> {
    values.iter().copied().find(|s| !s.is_empty())
}

fn normalize(msg: &Json, map: &mut HashMap<String, String>, bootstrap: &str) -> Option<Json> {
    let mut t = msg.s("type").to_owned();
    let p = &msg["payload"];
    if matches!(
        t.as_str(),
        "" | "session.events.set_subscription.response"
            | "fetch_agents_response"
            | "fetch_workspaces_response"
            | "list_terminals_response"
            | "subscribe_terminal_response"
            | "rpc_error"
    ) || t == "terminals_changed" && p["requestId"] == bootstrap
    {
        return None;
    }
    if t == "status" && !p.s("status").is_empty() {
        t += &format!(".{}", p.s("status"))
    }
    let agent = &p["agent"];
    let term = &p["terminal"];
    let a = first(&[p.s("agentId"), agent.s("id")]);
    let id = first(&[p.s("terminalId"), term.s("id")]);
    let mut w = first(&[
        p.s("workspaceId"),
        agent.s("workspaceId"),
        p["workspace"].s("id"),
        term.s("workspaceId"),
    ]);
    if let Some(a) = a {
        if let Some(w) = w {
            map.insert(a.into(), w.into());
        } else {
            w = map.get(a).map(String::as_str)
        }
    }
    let mut parts = vec![];
    for (key, v) in [
        ("agent", a),
        ("workspace", w),
        ("terminal", id),
        ("kind", first(&[p.s("kind")])),
        (
            "status",
            first(&[agent.s("status"), p.s("status")]).filter(|s| !t.ends_with(&format!(".{s}"))),
        ),
        ("reason", first(&[p.s("reason")])),
    ] {
        if let Some(v) = v {
            parts.push(format!("{key}={v}"))
        }
    }
    if let Some(title) = first(&[p.s("title"), agent.s("title")]) {
        parts.push(format!("title={}", json!(title)))
    }
    if t == "terminals_changed" && p["terminals"].is_array() {
        parts.push(format!("count={}", p.arr("terminals").len()))
    }
    if !p.s("pluginId").is_empty() {
        parts.push(format!("plugin={}", p.s("pluginId")))
    }
    if let Some(m) = first(&[p.s("message"), p.s("body")]) {
        let clipped = if m.chars().count() > 120 {
            format!("{}...", m.chars().take(117).collect::<String>())
        } else {
            m.into()
        };
        parts.push(format!("message={}", json!(clipped)))
    }
    if !p.s("error").is_empty() {
        parts.push(format!("error={}", p["error"]))
    }
    Some(
        json!({"ts":ws::now(),"type":t,"category":category(&t),"agent_id":a,"workspace_id":w,"terminal_id":id,"summary":parts.join(" "),"payload":if p.is_null(){json!({})}else{p.clone()}}),
    )
}

fn matches(c: &Cli, j: &Json) -> bool {
    let t = j.s("type").to_lowercase();
    let mut patterns = c
        .arg("type")
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .peekable();
    if patterns.peek().is_some()
        && !patterns.any(|pat| {
            let p = pat.to_lowercase();
            j["category"] == p
                || if p.contains('*') {
                    glob_match(&p, &t, false, false)
                } else {
                    t == p || t.starts_with(&format!("{p}.")) || t.starts_with(&format!("{p}_"))
                }
        })
    {
        return false;
    }
    let prefix = |key: &str, value: &str| {
        value
            .to_lowercase()
            .starts_with(&c.arg(key).trim().to_lowercase())
    };
    prefix("agent", j.s("agent_id"))
        && (prefix("workspace", j.s("workspace_id"))
            || t == "terminals_changed"
                && j["payload"]
                    .arr("terminals")
                    .iter()
                    .any(|v| prefix("workspace", v.s("workspaceId"))))
}

fn run_legacy_with_session(c: &Cli, mut s: Session, stop: &AtomicBool) -> Result {
    let terms = s.id("ev-terms");
    let agents = s.id("ev-agents");
    let workspaces = s.id("ev-workspaces");
    let sub = s.id("ev-sub");
    s.send(json!({
        "type": "session.events.set_subscription.request",
        "requestId": sub,
        "events": LEGACY_EVENTS,
        "notifications": false,
    }))?;
    for (kind, id) in [
        ("fetch_agents_request", &agents),
        ("fetch_workspaces_request", &workspaces),
    ] {
        s.send(json!({
            "type": kind,
            "requestId": id,
            "includeBackground": true,
            "page": {"limit":200},
            "subscribe": {},
        }))?
    }
    let mut request = json!({"type":"subscribe_terminals_request","requestId":terms});
    if c.has("workspace") {
        request["workspaceId"] = json!(c.arg("workspace"))
    }
    s.send(request)?;
    let mut map = HashMap::new();
    while !stop.load(Ordering::Relaxed) {
        let j = match s.next(Duration::from_millis(150)) {
            Ok(Frame::Json(j)) => j,
            Ok(Frame::Closed) => {
                c.note("the daemon closed the connection; run hexu events again to resume");
                break;
            }
            Err(e) => return Err(e),
            _ => continue,
        };
        let payload = &j["payload"];
        if j["type"] == "fetch_agents_response" && payload["requestId"] == agents {
            for a in payload.arr("agents") {
                if !a.s("id").is_empty() && !a.s("workspaceId").is_empty() {
                    map.insert(a.s("id").into(), a.s("workspaceId").into());
                }
            }
            continue;
        }
        if let Some(event) = normalize(&j, &mut map, &terms).filter(|j| matches(c, j)) {
            let text = format!(
                "{} [{}] {} {}",
                event.s("ts"),
                event.s("category"),
                event.s("type"),
                event.s("summary")
            );
            match c.write_output(event, text.trim_end()) {
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => break,
                result => result?,
            }
        }
    }
    Ok(())
}

pub fn run(c: &Cli, p: &Paths) -> Result {
    match c.command.as_str() {
        "events topics" => run_topics(c, p),
        "events list" => run_list(c, p),
        "events emit" => run_emit(c, p),
        "events tail" | "events" => run_tail(c, p),
        other => Err(usage(format!("unknown events subcommand \"{other}\""))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_filter() {
        let mut map = HashMap::from([("abc".into(), "w1".into())]);
        let e = normalize(
            &json!({"type":"agent_attention_required","payload":{"agentId":"abc","title":"test"}}),
            &mut map,
            "",
        )
        .unwrap();
        let mut c = Cli::default();
        c.parse(
            [
                "events",
                "--workspace",
                "W",
                "--type",
                "agent_*",
                "--agent",
                "a",
            ]
            .map(String::from)
            .into(),
        )
        .unwrap();
        assert_eq!(c.command, "events tail");
        assert!(matches(&c, &e));
        assert_eq!(e["summary"], "agent=abc workspace=w1 title=\"test\"");
        assert!(normalize(&json!({"type":"rpc_error"}), &mut map, "").is_none())
    }

    #[test]
    fn parses_events_subcommand_group_args() {
        let mut c = Cli::default();
        c.parse(["events", "topics", "--json"].map(String::from).into())
            .unwrap();
        assert_eq!(c.command, "events topics");
        assert!(c.json);

        let mut c = Cli::default();
        c.parse(
            [
                "events",
                "list",
                "agent.*",
                "--since",
                "42",
                "--limit",
                "25",
                "--workspace",
                "ws-1",
                "--agent",
                "ag-1",
                "--json",
            ]
            .map(String::from)
            .into(),
        )
        .unwrap();
        assert_eq!(c.command, "events list");
        assert_eq!(c.arg("pattern"), "agent.*");
        assert_eq!(c.arg("since"), "42");
        assert_eq!(c.arg("limit"), "25");
        assert_eq!(c.arg("workspace"), "ws-1");
        assert_eq!(c.arg("agent"), "ag-1");

        let mut c = Cli::default();
        c.parse(
            ["events", "tail", "workspace.>", "--since", "10", "--json"]
                .map(String::from)
                .into(),
        )
        .unwrap();
        assert_eq!(c.command, "events tail");
        assert_eq!(c.arg("pattern"), "workspace.>");
        assert_eq!(c.arg("since"), "10");

        let mut c = Cli::default();
        c.parse(
            ["events", "emit", "custom.demo.ping", r#"{"ok":true}"#, "--json"]
                .map(String::from)
                .into(),
        )
        .unwrap();
        assert_eq!(c.command, "events emit");
        assert_eq!(c.arg("topic"), "custom.demo.ping");
        assert_eq!(c.arg("payload"), r#"{"ok":true}"#);
    }

    #[test]
    fn formats_event_and_lag_lines() {
        let line = format_event_line(&json!({
            "seq": 12,
            "occurredAtMs": 1_700_000_000_000i64,
            "topic": "agent.turn.started",
            "source": { "kind": "plugin", "pluginId": "demo" },
            "workspaceId": "ws-1",
            "agentId": "ag-1",
            "payload": { "ok": true }
        }));
        assert!(line.starts_with("#12 "));
        assert!(line.contains("[plugin:demo]"));
        assert!(line.contains("agent.turn.started"));
        assert!(line.contains("workspace=ws-1"));
        assert!(line.contains("agent=ag-1"));

        let lag = format_lag_line(&json!({
            "reason": "epoch_mismatch",
            "dropped": 5,
            "nextSeq": 1,
            "busEpoch": "epoch-abc"
        }));
        assert!(lag.contains("reason=epoch_mismatch"));
        assert!(lag.contains("dropped=5"));
        assert!(lag.contains("nextSeq=1"));
        assert!(lag.contains("resyncRequired=true"));
    }
}
