use super::*;
use ws::{Frame, Session};

const RPC_TIMEOUT: Duration = Duration::from_secs(30);
const TURN_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_PROMPT_BYTES: u64 = 1024 * 1024;

fn record(output: &mut impl Write, data: Json) -> Result {
    writeln!(output, "{data}")
        .and_then(|_| output.flush())
        .map_err(|e| {
            if e.kind() == io::ErrorKind::BrokenPipe {
                error("broken_pipe", e)
            } else {
                e.into()
            }
        })?;
    Ok(())
}

fn exchange(
    session: &mut Session,
    name: &str,
    reply: &str,
    mut body: Json,
    timeout: Duration,
    mut event: impl FnMut(&Json) -> Result,
) -> Result<Json> {
    let id = session.id("headless");
    body["type"] = json!(name);
    body["requestId"] = json!(id);
    session.send(body)?;
    let deadline = Instant::now() + timeout;
    loop {
        match session.next(deadline.saturating_duration_since(Instant::now()))? {
            Frame::Json(mut msg) => {
                if msg["payload"]["requestId"] == id {
                    if msg["type"] == "rpc_error" {
                        return Err(error("daemon", msg["payload"].s("error")));
                    }
                    if msg["type"] == reply {
                        return Ok(msg["payload"].take());
                    }
                }
                event(&msg)?;
            }
            Frame::Tick => return Err(error("timeout", format!("timed out awaiting {reply}"))),
            Frame::Closed => return Err(error("daemon", format!("disconnected awaiting {reply}"))),
            _ => {}
        }
    }
}

fn execute(c: &Cli, p: &Paths, output: &mut impl Write) -> Result<i32> {
    let resume = c.get("resume");
    let provider = c.get("provider");
    match (resume, provider) {
        (Some(id), None) if !id.trim().is_empty() && !c.has("cwd") => {}
        (None, Some(provider)) if !provider.trim().is_empty() => {}
        _ => {
            return Err(usage(
                "choose --provider for a new agent or --resume for an existing agent",
            ));
        }
    }
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return Err(usage("pipe a UTF-8 prompt into stdin"));
    }
    let mut prompt = Vec::new();
    stdin.take(MAX_PROMPT_BYTES + 1).read_to_end(&mut prompt)?;
    if prompt.len() as u64 > MAX_PROMPT_BYTES {
        return Err(usage("stdin prompt exceeds 1 MiB"));
    }
    let prompt = String::from_utf8(prompt).map_err(|_| usage("stdin must be UTF-8"))?;
    if prompt.trim().is_empty() {
        return Err(usage("stdin prompt is empty"));
    }

    let mut session = Session::connect(c, p, false)?;
    let agent = if let Some(id) = resume {
        let response = exchange(
            &mut session,
            "fetch_agent_request",
            "fetch_agent_response",
            json!({"agentId": id}),
            RPC_TIMEOUT,
            |_| Ok(()),
        )?;
        if response["agent"].is_null() {
            let detail = response.s("error");
            return Err(error(
                "not_found",
                if detail.is_empty() {
                    "agent not found"
                } else {
                    detail
                },
            ));
        }
        response["agent"].s("id").to_owned()
    } else {
        let cwd = match (session.remote, c.get("cwd")) {
            (_, Some(path)) if path.trim().is_empty() => return Err(usage("--cwd must not be empty")),
            (true, Some(path)) => path.to_owned(),
            (true, None) => {
                return Err(usage("specify --cwd on the remote host when creating an agent"));
            }
            (false, path) => {
                let resolved = match path {
                    Some(path) => resolve(expand(path)),
                    None => env::current_dir()?,
                };
                resolved
                    .into_os_string()
                    .into_string()
                    .map_err(|_| usage("agent directory must be UTF-8"))?
            }
        };
        let response = exchange(
            &mut session,
            "create_agent_request",
            "status",
            json!({"config": {"provider": provider, "cwd": cwd}}),
            RPC_TIMEOUT,
            |_| Ok(()),
        )?;
        if response["status"] != "agent_created" {
            return Err(error("daemon", response.s("error")));
        }
        response.s("agentId").to_owned()
    };
    if agent.is_empty() {
        return Err(error("daemon", "daemon did not return an agent ID"));
    }
    record(
        output,
        json!({"type": "session", "agent_id": agent, "resumed": resume.is_some()}),
    )?;

    let subscription = exchange(
        &mut session,
        "agent.timeline.set_subscription.request",
        "agent.timeline.set_subscription.response",
        json!({"agentIds": [&agent]}),
        RPC_TIMEOUT,
        |_| Ok(()),
    )?;
    if !subscription.arr("agentIds").iter().any(|id| id == &agent) {
        return Err(error(
            "daemon",
            "daemon did not subscribe to the agent timeline",
        ));
    }
    let mut event = |msg: &Json| {
        let payload = &msg["payload"];
        if msg["type"] == "agent_stream" && payload["agentId"] == agent {
            record(
                output,
                json!({"type": "event", "agent_id": agent, "payload": payload}),
            )?;
        }
        Ok(())
    };
    let sent = exchange(
        &mut session,
        "send_agent_message_request",
        "send_agent_message_response",
        json!({"agentId": agent, "text": prompt, "activeTurnBehavior": "queue"}),
        RPC_TIMEOUT,
        &mut event,
    )?;
    if !sent.yes("accepted") {
        return Err(error("daemon", sent.s("error")));
    }
    let result = exchange(
        &mut session,
        "wait_for_finish_request",
        "wait_for_finish_response",
        json!({"agentId": agent, "timeoutMs": TURN_TIMEOUT.as_millis() as u64}),
        TURN_TIMEOUT + Duration::from_secs(5),
        event,
    )?;
    let code = match result.s("status") {
        "idle" => 0,
        "timeout" => 6,
        "error" => 11,
        "permission" => 13,
        _ => return Err(error("daemon", "daemon returned an unknown turn status")),
    };
    record(
        output,
        json!({
            "type": "result",
            "agent_id": agent,
            "status": result["status"],
            "last_message": result["lastMessage"],
            "error": result["error"],
        }),
    )?;
    Ok(code)
}

pub fn run(c: &Cli, p: &Paths) -> Result<i32> {
    match execute(c, p, &mut io::stdout().lock()) {
        Err(e) if e.kind == "broken_pipe" => Ok(0),
        result => result,
    }
}
