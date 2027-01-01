use super::*;
use std::{
    collections::HashMap,
    sync::atomic::{AtomicBool, Ordering},
};
use ws::{Frame, Session};
const EVENTS: &[&str] = &[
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
pub fn run(c: &Cli, p: &Paths) -> Result {
    static STOP: AtomicBool = AtomicBool::new(false);
    ctrlc::set_handler(|| STOP.store(true, Ordering::Relaxed)).map_err(|e| error("io", e))?;
    let mut s = Session::connect(c, p, true)?;
    let terms = s.id("ev-terms");
    let agents = s.id("ev-agents");
    let workspaces = s.id("ev-workspaces");
    let sub = s.id("ev-sub");
    s.send(json!({
        "type": "session.events.set_subscription.request",
        "requestId": sub,
        "events": EVENTS,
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
    while !STOP.load(Ordering::Relaxed) {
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
        assert!(matches(&c, &e));
        assert_eq!(e["summary"], "agent=abc workspace=w1 title=\"test\"");
        assert!(normalize(&json!({"type":"rpc_error"}), &mut map, "").is_none())
    }
}
