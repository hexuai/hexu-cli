use serde_json::{Value, json};
use std::{
    net::{TcpListener, TcpStream},
    process::{Command, Output},
    thread,
    time::Duration,
};
use tempfile::TempDir;
use tungstenite::{Message, WebSocket};
const BIN: &str = env!("CARGO_BIN_EXE_hexu");

fn isolated(root: &TempDir) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.env("HOME", root.path())
        .env("XDG_STATE_HOME", root.path().join("state"))
        .env("USERPROFILE", root.path())
        .env("HEXU_PREFIX", root.path())
        .env("PASEO_HOME", root.path().join("daemon"))
        .env_remove("PASEO_PASSWORD")
        .env_remove("HEXU_UPDATED")
        .env_remove("PASEO_HOST")
        .env_remove("HEXU_APPIMAGE_PATH")
        .env_remove("HEXU_DEBUG");
    cmd
}
fn json_output(out: Output) -> Value {
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}
type Socket = WebSocket<TcpStream>;
fn receive(socket: &mut Socket) -> Value {
    serde_json::from_str(socket.read().unwrap().to_text().unwrap()).unwrap()
}
fn send(socket: &mut Socket, msg: Value) {
    socket
        .send(Message::text(
            json!({"type":"session","message":msg}).to_string(),
        ))
        .unwrap();
}
fn daemon(listener: TcpListener) -> Socket {
    handshake(listener, true)
}
fn handshake(listener: TcpListener, readonly: bool) -> Socket {
    let (stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut socket = tungstenite::accept(stream).unwrap();
    let hello = receive(&mut socket);
    assert_eq!(hello["type"], "hello");
    assert_eq!(
        hello["sessionPermissions"],
        if readonly { json!(["workspace.read", "daemon.read"]) } else { Value::Null }
    );
    assert_eq!(hello["protocolVersion"], 1);
    send(
        &mut socket,
        json!({"type":"status","payload":{"status":"server_info","serverId":"test"}}),
    );
    socket
}
fn host(listener: &TcpListener) -> String {
    format!("ws://{}/ws", listener.local_addr().unwrap())
}
#[test]
fn list_terminals_over_websocket() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || {
        let mut ws = daemon(l);
        let request = &receive(&mut ws)["message"];
        assert_eq!(request["type"], "list_terminals_request");
        assert_eq!(request["workspaceId"], "w");
        send(
            &mut ws,
            json!({"type":"list_terminals_response","payload":{"requestId":request["requestId"],"terminals":[{"id":"t","workspaceId":"w","exitCode":12}]}}),
        );
    });
    let out = isolated(&tmp)
        .args(["term", "list", "--workspace", "w", "--host", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    let row = &json_output(out)["items"][0];
    assert_eq!(row["id"], "t");
    assert_eq!(row["exit_code"], 12);
    assert_eq!(row["status"], "exited")
}
#[test]
fn failed_requests_are_not_replayed() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || {
        let mut ws = daemon(l);
        let _ = receive(&mut ws);
        ws.close(None).unwrap();
    });
    let out = isolated(&tmp)
        .args(["term", "list", "--host", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(11));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("closed"), "{stderr}");
    assert!(stderr.contains("hexu doctor"), "{stderr}");
}
fn subscriptions(ws: &mut Socket) {
    for _ in 0..4 {
        let msg = receive(ws);
        let t = msg["message"]["type"].as_str().unwrap();
        assert!(matches!(
            t,
            "session.events.set_subscription.request"
                | "fetch_agents_request"
                | "fetch_workspaces_request"
                | "subscribe_terminals_request"
        ));
    }
}
fn event(id: &str) -> Value {
    json!({"type":"agent_attention_required","payload":{"agentId":id,"workspaceId":"workspace","title":"A\nB"}})
}
#[test]
fn events_are_read_only_filtered_ndjson() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || {
        let mut ws = daemon(l);
        subscriptions(&mut ws);
        for id in ["a1", "b2", "a3"] {
            send(&mut ws, event(id))
        }
        ws.close(None).unwrap();
    });
    let out = isolated(&tmp)
        .args([
            "events",
            "--agent",
            "A",
            "--type",
            "agent_*",
            "--workspace",
            "work",
            "--host",
            &url,
        ])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(out.status.success(), "{out:?}");
    let rows = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["agent_id"], "a1");
    assert_eq!(rows[1]["agent_id"], "a3");
    assert_eq!(rows[0]["payload"]["title"], "A\nB")
}
#[cfg(unix)]
#[test]
fn events_stop_on_interrupt_or_closed_pipe() {
    for interrupt in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let mut child = isolated(&tmp)
            .args(["events", "--host", &url])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut socket = daemon(l);
        subscriptions(&mut socket);
        let close = if interrupt {
            assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
            socket.read().unwrap()
        } else {
            drop(child.stdout.take());
            // A process that another thread starts has the pipe for a moment too, so the first event may
            // still find a reader.
            let wait = Some(Duration::from_millis(100));
            socket.get_mut().set_read_timeout(wait).unwrap();
            let mut tries = 0..50;
            let close = tries.find_map(|_| {
                send(&mut socket, event("a"));
                socket.read().ok()
            });
            close.expect("hexu ends")
        };
        assert!(close.is_close());
        assert!(child.wait().unwrap().success())
    }
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod releases {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::{
        fs,
        io::{BufRead, BufReader, Write},
    };
    const TAG: &str = "hexu-v900.1.2-3";
    const SCRIPT: &str = "#!/bin/sh\n[ \"$1\" = schema ] && echo '{\"version\":\"hexu-v900.1.2-3\"}' || echo hexu-v900.1.2-3\n";
    fn serve(l: TcpListener, count: usize, program: &str, checksum: &str) {
        for _ in 0..count {
            let (mut stream, _) = l.accept().unwrap();
            let mut input = BufReader::new(&stream);
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            let path = line.split_whitespace().nth(1).unwrap();
            for header in input.lines() {
                if header.unwrap().is_empty() {
                    break;
                }
            }
            let mut status = "200 OK";
            let body = if path.starts_with("/repos/hexuai/hexu-cli/releases") {
                json!([
                    {"tag_name": TAG, "assets": [{"name": "hexu-linux-x64"}]},
                    {"tag_name": "hexu-v999.0.0", "draft": true, "assets": [{"name": "hexu-linux-x64"}]}
                ])
                .to_string()
            } else if path.starts_with("/repos/hexuai/hexu-server/releases") {
                json!([
                    {"tag_name": "hexu-server-v5.1.3", "assets": [{"name": "hexu-server-linux-x64.sha256"}, {"name": "hexu-server-windows-x64.exe"}]},
                    {"tag_name": "hexu-server-v5.1.2-3", "assets": [{"name": "hexu-server-linux-x64"}]},
                    {"tag_name": "v5.0.0-hexu-1", "assets": [{"name": "hexud-linux-x64"}]}
                ])
                .to_string()
            } else if path.starts_with("/repos/hexuai/hexu-ui/releases") {
                json!([
                    {"tag_name": "hexu-ui-v3.0.1", "assets": [{"name": "hexu-ui-linux-x64"}]},
                    {"tag_name": "hexu-ui-v3.0.0", "assets": [{"name": "hexu-ui-linux-x64.AppImage"}]}
                ])
                .to_string()
            } else if path.starts_with("/repos/hexuai/hexu/releases") {
                json!([
                    {"tag_name": "hexu-packages-v3.0.1", "assets": [{"name": "hexu-ui-linux-x64.AppImage"}]}
                ])
                .to_string()
            } else if path == "/hexuai/hexu-server/releases/latest" {
                status = "302 Found\r\nLocation: /hexuai/hexu-server/releases/tag/hexu-server-v5.1.3";
                String::new()
            } else if path == "/hexuai/hexu/releases/download/hexu-packages-v3.0.1/hexu-ui-linux-x64.AppImage.sha256" {
                "f".repeat(64)
            } else if path == "/hexuai/hexu/releases/download/hexu-packages-v3.0.1/hexu-ui-linux-x64.AppImage" {
                assert!(line.starts_with("HEAD "), "{line}");
                String::new()
            } else if path == "/hexuai/hexu-cli/releases/download/hexu-v900.1.2-3/hexu-linux-x64.sha256" {
                format!("{checksum}  hexu-linux-x64\n")
            } else {
                assert_eq!(path, "/hexuai/hexu-cli/releases/download/hexu-v900.1.2-3/hexu-linux-x64");
                program.to_owned()
            };
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap()
        }
    }
    #[test]
    fn independent_tracks_and_appimage() {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let server = thread::spawn(move || serve(l, 8, SCRIPT, &"a".repeat(64)));
        let output = isolated(&tmp)
            .env("HEXU_GITHUB", url)
            .args(["upgrade", "--check", "--appimage", "--json"])
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&output.stderr).contains("rerun without --check"));
        let j = json_output(output);
        server.join().unwrap();
        assert_eq!(j["tag"], "hexu-server-v5.1.2-3");
        assert_eq!(j["hexu_tag"], TAG);
        assert_eq!(j["hexu_ui_tag"], "hexu-ui-v3.0.1");
        assert_eq!(j["update_available"], true);
        assert!(!tmp.path().join("opt").exists())
    }
    #[test]
    fn sha_and_version_gate_atomic_self_replacement() {
        for (program, valid, code) in [
            (SCRIPT, false, 7),
            ("#!/bin/sh\necho wrong\n", true, 9),
            (SCRIPT, true, 0),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let target = tmp.path().join("hexu");
            fs::copy(BIN, &target).unwrap();
            let original = fs::metadata(&target).unwrap().len();
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}", l.local_addr().unwrap());
            let sum = if valid {
                format!("{:x}", Sha256::digest(program.as_bytes()))
            } else {
                "0".repeat(64)
            };
            // A damaged download is fetched three times before it is given up.
            let requests = if valid { 3 } else { 5 };
            let server = thread::spawn(move || serve(l, requests, program, &sum));
            let out = Command::new(&target)
                .env("HEXU_GITHUB", url)
                .env("HEXU_PREFIX", tmp.path())
                .env("PASEO_HOME", tmp.path().join("daemon"))
                .env_remove("HEXU_UPDATED")
                .args(["update", "--only", "hexu", "--json"])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(code), "{out:?}");
            server.join().unwrap();
            assert!(
                fs::read(tmp.path().join("opt/.hexu.lock"))
                    .unwrap()
                    .is_empty()
            );
            if code == 0 {
                assert_eq!(json_output(out)["hexu_changed"], true);
                assert_eq!(fs::read_to_string(target).unwrap(), SCRIPT)
            } else {
                assert_eq!(fs::metadata(&target).unwrap().len(), original);
                assert!(
                    Command::new(target)
                        .arg("--version")
                        .output()
                        .unwrap()
                        .status
                        .success()
                )
            }
        }
    }
    #[test]
    fn stalled_release_check_exits_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let out = isolated(&tmp)
            .env("HEXU_GITHUB", url)
            .args(["update", "--check", "--only-daemon"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(6), "{out:?}");
        let e: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(e["error"]["kind"], "timeout")
    }

    #[test]
    fn stalled_checksum_body_times_out() {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        let server = thread::spawn(move || {
            serve(l.try_clone().unwrap(), 1, SCRIPT, "");
            let (mut stream, _) = l.accept().unwrap();
            let input = BufReader::new(&stream);
            for s in input.lines() {
                if s.unwrap().is_empty() {
                    break;
                }
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 64\r\n\r\na")
                .unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut buf = [0; 1];
            assert_eq!(std::io::Read::read(&mut stream, &mut buf).unwrap(), 0);
        });
        let out = isolated(&tmp)
            .env("HEXU_GITHUB", url)
            .args(["update", "--check", "--only-hexu"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(6), "{out:?}");
        server.join().unwrap();
    }
}

fn error_output(out: Output, code: i32) -> Value {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    serde_json::from_slice::<Value>(&out.stderr).unwrap()["error"].clone()
}

#[test]
fn daemon_endpoint_failure_identifies_flag_environment_and_local_config() {
    let tmp = tempfile::tempdir().unwrap();
    let e = error_output(
        isolated(&tmp)
            .args(["term", "list", "--host", "127.0.0.1:0"])
            .output()
            .unwrap(),
        2,
    );
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("--host: daemon port")
    );
    assert!(e["hint"].as_str().unwrap().contains("hexu term list --host"));

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let e = error_output(
        isolated(&tmp)
            .env("PASEO_HOST", format!("ws://user:example-secret@{addr}/ws"))
            .args(["term", "list"])
            .output()
            .unwrap(),
        5,
    );
    assert!(e["message"].as_str().unwrap().contains("PASEO_HOST"));
    assert!(!e.to_string().contains("example-secret"));
    assert!(e["hint"].as_str().unwrap().contains("hexu term list --host"));

    let home = tmp.path().join("daemon");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(
        home.join("config.json"),
        json!({"daemon":{"listen":addr.to_string()}}).to_string(),
    )
    .unwrap();
    let e = error_output(isolated(&tmp).args(["term", "list"]).output().unwrap(), 5);
    assert!(e["message"].as_str().unwrap().contains("cannot connect"));
    assert!(e["hint"].as_str().unwrap().contains("hexu start"));
}

#[test]
fn corrupt_pid_lock_points_to_doctor_and_explicit_host_can_bypass_it() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("daemon");
    std::fs::create_dir(&home).unwrap();
    let lock = home.join("paseo.pid");
    for raw in ["{", "[]"] {
        std::fs::write(&lock, raw).unwrap();
        let e = error_output(isolated(&tmp).args(["term", "list"]).output().unwrap(), 8);
        assert!(e["message"].as_str().unwrap().contains("paseo.pid"));
        assert!(e["hint"].as_str().unwrap().contains("hexu doctor"));
        assert!(e["hint"].as_str().unwrap().contains("delete that file"));
        assert_eq!(std::fs::read_to_string(&lock).unwrap(), raw);
    }

    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || {
        let mut ws = daemon(l);
        let request = receive(&mut ws);
        send(
            &mut ws,
            json!({"type":"list_terminals_response",
            "payload":{"requestId":request["message"]["requestId"],"terminals":[]}}),
        );
    });
    let out = isolated(&tmp)
        .args(["term", "list", "--host", &url])
        .output()
        .unwrap();
    assert_eq!(json_output(out)["items"], json!([]));
    server.join().unwrap();
}

#[test]
fn handshake_rejections_offer_authentication_and_version_recovery() {
    for (frame, expected, hint) in [
        (
            json!({"type":"hello.rejected","reason":"incorrect_password"}),
            "incorrect_password",
            "PASEO_PASSWORD",
        ),
        (
            json!({"type":"hello.rejected","reason":"incompatible_protocol"}),
            "incompatible_protocol",
            "hexu update --check",
        ),
        (
            json!({"type":"hello.challenge"}),
            "paired device key authentication",
            "hexu term list",
        ),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let server = thread::spawn(move || {
            let (stream, _) = l.accept().unwrap();
            let mut ws = tungstenite::accept(stream).unwrap();
            assert_eq!(receive(&mut ws)["type"], "hello");
            ws.send(Message::text(frame.to_string())).unwrap();
        });
        let out = isolated(&tmp)
            .args(["term", "list", "--host", &url])
            .output()
            .unwrap();
        server.join().unwrap();
        let e = error_output(out, 11);
        assert!(e["message"].as_str().unwrap().contains(expected), "{e}");
        assert!(e["hint"].as_str().unwrap().contains(hint), "{e}");
    }
}

#[test]
fn malformed_events_fail_instead_of_exiting_successfully() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || {
        let mut ws = daemon(l);
        subscriptions(&mut ws);
        ws.send(Message::text("{")).unwrap();
    });
    let out = isolated(&tmp)
        .args(["events", "--host", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    let e = error_output(out, 11);
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("invalid WebSocket JSON")
    );
    assert!(e["hint"].as_str().unwrap().contains("hexu doctor"));
}

fn mutable_terminal(listener: TcpListener, terminals: Value) -> Socket {
    terminal_host(listener, "test", terminals)
}
fn terminal_host(listener: TcpListener, server_id: &str, terminals: Value) -> Socket {
    let mut ws = identified(listener, server_id);
    let request = receive(&mut ws);
    assert_eq!(request["message"]["type"], "list_terminals_request");
    send(
        &mut ws,
        json!({"type":"list_terminals_response","payload":{
            "requestId":request["message"]["requestId"],"terminals":terminals
        }}),
    );
    ws
}
fn identified(listener: TcpListener, server_id: &str) -> Socket {
    let (stream, _) = listener.accept().unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut ws = tungstenite::accept(stream).unwrap();
    assert_eq!(receive(&mut ws)["type"], "hello");
    send(
        &mut ws,
        json!({"type":"status","payload":{"status":"server_info","serverId":server_id}}),
    );
    ws
}

#[test]
fn invalid_terminal_list_fails_instead_of_reporting_no_matches() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || mutable_terminal(l, json!(null)));
    let out = isolated(&tmp)
        .args(["term", "list", "--host", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    let e = error_output(out, 11);
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("invalid terminal list")
    );
}

#[test]
fn term_send_does_not_report_success_after_disconnect() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || {
        let mut ws = mutable_terminal(l, json!([{"id":"t"}]));
        assert_eq!(receive(&mut ws)["message"]["type"], "terminal_input");
        ws.close(None).unwrap();
    });
    let out = isolated(&tmp)
        .args(["term", "send", "t", "hello", "--host", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    let e = error_output(out, 11);
    assert!(e["hint"].as_str().unwrap().contains("hexu term list"));
}

#[test]
fn terminal_kill_requires_confirmation_and_reports_refused_orphan_kills() {
    let tmp = tempfile::tempdir().unwrap();
    for (target, orphan) in [("t", false), ("--orphans", true)] {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let server = thread::spawn(move || {
            let mut ws = mutable_terminal(l, json!([{"id":"t","orphaned":true}]));
            if orphan {
                let request = receive(&mut ws);
                assert_eq!(request["message"]["type"], "fetch_workspaces_request");
                send(
                    &mut ws,
                    json!({"type":"fetch_workspaces_response","payload":{
                        "requestId":request["message"]["requestId"],"workspaces":[]
                    }}),
                );
            }
            let request = receive(&mut ws);
            assert_eq!(request["message"]["type"], "kill_terminal_request");
            let mut payload = json!({"requestId":request["message"]["requestId"]});
            if orphan {
                payload["success"] = json!(false);
            }
            send(
                &mut ws,
                json!({"type":"kill_terminal_response","payload":payload}),
            );
        });
        let mut cmd = isolated(&tmp);
        cmd.args(["term", "kill", target, "--host", &url]);
        if orphan {
            cmd.args(["-otext"]);
        }
        let out = cmd.output().unwrap();
        server.join().unwrap();
        if orphan {
            assert!(out.status.success(), "{out:?}");
            assert!(
                String::from_utf8(out.stdout)
                    .unwrap()
                    .contains("failed to kill t")
            );
        } else {
            let e = error_output(out, 11);
            assert!(e["message"].as_str().unwrap().contains("did not confirm"));
            assert!(e["hint"].as_str().unwrap().contains("hexu term list"));
        }
    }
}

#[test]
fn term_wait_rejects_ambiguous_cached_labels() {
    let tmp = tempfile::tempdir().unwrap();
    seed_terminal_state(
        &tmp,
        json!({
            "trm_a":{"id":"trm_a","label":"build","exitCode":0},
            "trm_b":{"id":"trm_b","label":"build","exitCode":1}
        }),
    );
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || {
        let mut ws = daemon(l);
        let request = receive(&mut ws);
        send(
            &mut ws,
            json!({"type":"list_terminals_response","payload":{
                "requestId":request["message"]["requestId"],"terminals":[]
            }}),
        );
    });
    let out = isolated(&tmp)
        .args(["term", "wait", "build", "--host", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    let e = error_output(out, 4);
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("matches multiple terminals")
    );
}

#[test]
fn term_kill_passes_workspace_filter_when_resolving_a_label() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || {
        let (stream, _) = l.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut ws = tungstenite::accept(stream).unwrap();
        assert_eq!(receive(&mut ws)["type"], "hello");
        send(
            &mut ws,
            json!({"type":"status","payload":{"status":"server_info"}}),
        );
        let request = receive(&mut ws);
        assert_eq!(request["message"]["workspaceId"], "selected");
        send(
            &mut ws,
            json!({"type":"list_terminals_response","payload":{
                "requestId":request["message"]["requestId"],"terminals":[{"id":"t","title":"build"}]
            }}),
        );
        let request = receive(&mut ws);
        assert_eq!(request["message"]["terminalId"], "t");
        send(
            &mut ws,
            json!({"type":"kill_terminal_response","payload":{
                "requestId":request["message"]["requestId"],"success":true
            }}),
        );
    });
    let out = isolated(&tmp)
        .args([
            "term",
            "kill",
            "build",
            "--workspace",
            "selected",
            "--host",
            &url,
        ])
        .output()
        .unwrap();
    server.join().unwrap();
    assert_eq!(json_output(out)["killed"], true);
}

#[cfg(unix)]
#[test]
fn ssh_failures_say_what_to_do() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    // Stands in for ssh: the probe finds a running daemon, and the forward fails.
    let ssh = tmp.path().join("ssh");
    std::fs::write(
        &ssh,
        r#"#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = -N ]; then
    echo 'bind [127.0.0.1]:1: Address already in use' >&2
    exit 255
  fi
done
case "$*" in
  *denied*) echo 'user@denied: Permission denied (publickey).' >&2; exit 255 ;;
esac
printf 'RUNNING=1\nPORT=6767\n'
"#,
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!(
        "{}:{}",
        tmp.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );
    // A port that refuses connections, so that no tunnel is there to reuse.
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port().to_string()
    };
    for (host, wanted) in [
        ("box", format!("local port {port} is taken")),
        ("denied", "check that ssh denied connects".into()),
    ] {
        let out = isolated(&tmp)
            .env("PATH", &path)
            .args(["ssh", host, "--port", &port])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(5), "{out:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains(&wanted), "{stderr}");
    }
}

#[test]
fn headless_streams_new_and_resumed_turns() {
    use std::io::Write;
    use std::process::Stdio;

    for (resume, status, code) in [
        (false, "idle", 0),
        (true, "idle", 0),
        (true, "error", 11),
        (true, "permission", 13),
        (true, "timeout", 6),
        (true, "missing", 3),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&listener);
        let server = thread::spawn(move || {
            let mut ws = handshake(listener, false);
            let req = &receive(&mut ws)["message"];
            if resume {
                assert_eq!(req["type"], "fetch_agent_request");
                assert_eq!(req["agentId"], "test");
                let agent = if status == "missing" {
                    Value::Null
                } else {
                    json!({"id":"test-agent"})
                };
                send(&mut ws, json!({"type":"fetch_agent_response","payload":{
                    "requestId":req["requestId"],"agent":agent
                }}));
                if status == "missing" {
                    assert!(ws.read().unwrap().is_close());
                    return;
                }
            } else {
                assert_eq!(req["type"], "create_agent_request");
                assert_eq!(req["config"]["provider"], "test-provider");
                assert_eq!(req["config"]["cwd"], r"C:\Projects\demo");
                send(&mut ws, json!({"type":"status","payload":{
                    "requestId":req["requestId"],"status":"agent_created","agentId":"test-agent"
                }}));
            }
            let req = &receive(&mut ws)["message"];
            assert_eq!(req["type"], "agent.timeline.set_subscription.request");
            assert_eq!(req["agentIds"], json!(["test-agent"]));
            send(&mut ws, json!({"type":"agent.timeline.set_subscription.response","payload":{
                "requestId":req["requestId"],"agentIds":req["agentIds"]
            }}));
            let req = &receive(&mut ws)["message"];
            assert_eq!(req["type"], "send_agent_message_request");
            assert_eq!(req["agentId"], "test-agent");
            assert_eq!(req["text"], "line one\nline two\n");
            for agent in ["unrelated", "test-agent"] {
                send(&mut ws, json!({"type":"agent_stream","payload":{
                    "agentId":agent,"event":{"text":"a\nb"}
                }}));
            }
            send(&mut ws, json!({"type":"send_agent_message_response","payload":{
                "requestId":req["requestId"],"accepted":true
            }}));
            let req = &receive(&mut ws)["message"];
            assert_eq!(req["type"], "wait_for_finish_request");
            assert_eq!(req["agentId"], "test-agent");
            send(&mut ws, json!({"type":"wait_for_finish_response","payload":{
                "requestId":req["requestId"],"status":status,"lastMessage":"a\nb"
            }}));
        });
        let mut command = isolated(&tmp);
        command.args(["headless", "--host", &url]);
        if resume {
            command.args(["--resume", "test"]);
        } else {
            command.args(["--provider", "test-provider", "--cwd", r"C:\Projects\demo"]);
        }
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn().unwrap();
        child.stdin.take().unwrap().write_all(b"line one\nline two\n").unwrap();
        let out = child.wait_with_output().unwrap();
        server.join().unwrap();
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        if status == "missing" {
            assert!(out.stdout.is_empty());
            continue;
        }
        let output = String::from_utf8(out.stdout).unwrap();
        assert!(output.ends_with('\n'));
        let rows: Vec<Value> = output.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(rows.len(), 3, "{output}");
        assert_eq!(rows[0], json!({"type":"session","resumed":resume,"agent_id":"test-agent"}));
        assert_eq!(rows[1]["type"], "event");
        assert_eq!(rows[1]["payload"]["event"]["text"], "a\nb");
        assert_eq!(rows[2]["status"], status);
        assert_eq!(rows[2]["type"], "result");
    }
}

#[test]
fn headless_requires_a_directory_for_a_new_remote_agent() {
    use std::io::Write;
    use std::process::Stdio;

    let tmp = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&listener);
    let server = thread::spawn(move || {
        let mut ws = handshake(listener, false);
        assert!(ws.read().unwrap().is_close(), "must not send a create request");
    });
    let mut child = isolated(&tmp)
        .args(["headless", "--host", &url, "--provider", "test-provider"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"prompt").unwrap();
    let out = child.wait_with_output().unwrap();
    server.join().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty());
    assert!(String::from_utf8_lossy(&out.stderr).contains("specify --cwd on the remote host"), "{out:?}");
}

/// Saved terminals in a daemon home whose own daemon is "test".
fn seed_terminal_state(root: &TempDir, terminals: Value) -> std::path::PathBuf {
    let home = root.path().join("daemon");
    std::fs::create_dir(&home).unwrap();
    std::fs::write(home.join("server-id"), "test\n").unwrap();
    let file = home.join("hexu-term-state.json");
    std::fs::write(&file, json!({"version":1,"terminals":terminals}).to_string()).unwrap();
    file
}
fn waiting_terminal(listener: TcpListener) -> Socket {
    let mut ws = mutable_terminal(listener, json!([{"id":"t"}]));
    for expected in ["subscribe_terminal_request", "subscribe_terminals_request"] {
        assert_eq!(receive(&mut ws)["message"]["type"], expected);
    }
    ws
}

#[test]
fn term_wait_does_not_report_success_without_an_exit_code() {
    let tmp = tempfile::tempdir().unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    // The daemon's exit message names the terminal and carries no exit code.
    let server = thread::spawn(move || {
        let mut ws = waiting_terminal(l);
        send(
            &mut ws,
            json!({"type":"terminal_stream_exit","payload":{"terminalId":"t"}}),
        );
        ws
    });
    let out = isolated(&tmp)
        .args(["term", "wait", "t", "--host", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    assert!(out.stdout.is_empty(), "{out:?}");
    let e = error_output(out, 11);
    assert!(
        e["message"]
            .as_str()
            .unwrap()
            .contains("exit code is unknown"),
        "{e}"
    );
    assert!(e["hint"].as_str().unwrap().contains("hexu term run"));
}

#[test]
fn term_wait_after_kill_does_not_report_success() {
    let tmp = tempfile::tempdir().unwrap();
    let file = seed_terminal_state(
        &tmp,
        json!({"t":{"id":"t","label":"build","status":"killed","exitCode":null}}),
    );
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let server = thread::spawn(move || mutable_terminal(l, json!([])));
    let out = isolated(&tmp)
        .args(["term", "wait", "build", "--host", &url])
        .output()
        .unwrap();
    server.join().unwrap();
    let e = error_output(out, 11);
    assert!(
        e["message"].as_str().unwrap().contains("was killed"),
        "{e}"
    );
    let state: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(state["terminals"]["t"]["status"], "killed");
}

#[cfg(unix)]
#[test]
fn interrupting_term_wait_leaves_the_terminal_running() {
    let tmp = tempfile::tempdir().unwrap();
    let file = seed_terminal_state(
        &tmp,
        json!({"t":{"id":"t","status":"running","exitCode":null}}),
    );
    let before = std::fs::read(&file).unwrap();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let child = isolated(&tmp)
        .args(["term", "wait", "t", "--host", &url])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // The interrupt handler is in place before the client connects.
    let _socket = waiting_terminal(l);
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGINT) }, 0);
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(130), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("still running"),
        "{out:?}"
    );
    assert_eq!(std::fs::read(file).unwrap(), before);
}

#[test]
fn term_attach_does_not_treat_a_failed_stream_as_an_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let file = seed_terminal_state(&tmp, json!({}));
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = host(&l);
    let mut child = isolated(&tmp)
        .args(["term", "attach", "t", "--host", &url])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // Closed input would detach, so it stays open until the command has ended.
    let stdin = child.stdin.take();
    let mut ws = mutable_terminal(l, json!([{"id":"t"}]));
    let request = receive(&mut ws);
    assert_eq!(request["message"]["type"], "subscribe_terminal_request");
    send(
        &mut ws,
        json!({"type":"subscribe_terminal_response","payload":{
            "requestId":request["message"]["requestId"],"terminalId":"t","slot":1
        }}),
    );
    assert!(ws.read().unwrap().is_binary());
    send(
        &mut ws,
        json!({"type":"terminal_stream_exit","payload":{"terminalId":"t","error":"replay overflow"}}),
    );
    let out = child.wait_with_output().unwrap();
    drop(stdin);
    assert_eq!(out.status.code(), Some(11), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("replay overflow"), "{stderr}");
    assert!(stderr.contains("hexu term attach t"), "{stderr}");
    let state: Value = serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap();
    assert_eq!(state["terminals"]["t"]["status"], "running");
}

fn terminal_state(file: &std::path::Path) -> Value {
    serde_json::from_slice(&std::fs::read(file).unwrap()).unwrap()
}

// Every mock daemon here has a loopback address, as the end of an SSH tunnel does.
#[test]
fn term_wait_uses_only_saved_terminals_of_the_host_it_reached() {
    let tmp = tempfile::tempdir().unwrap();
    let file = seed_terminal_state(
        &tmp,
        json!({
            "t":{"id":"t","label":"build","status":"exited","exitCode":0,"finishedAt":"x"},
            "host-a/t":{"id":"t","label":"build","serverId":"host-a","status":"exited","exitCode":7,"finishedAt":"x"}
        }),
    );
    let before = std::fs::read(&file).unwrap();
    for (server_id, code) in [("host-b", 3), ("", 3), ("host-a", 7), ("test", 0)] {
        for target in ["t", "build"] {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = host(&l);
            let server = thread::spawn(move || terminal_host(l, server_id, json!([])));
            let out = isolated(&tmp)
                .args(["term", "wait", target, "--host", &url])
                .output()
                .unwrap();
            server.join().unwrap();
            if code == 3 {
                let e = error_output(out, 3);
                assert!(
                    e["message"].as_str().unwrap().contains("no terminal matches"),
                    "{e}"
                );
                assert_eq!(std::fs::read(&file).unwrap(), before);
            } else {
                assert_eq!(out.status.code(), Some(code), "{out:?}");
                let data: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(data["exit_code"], code);
            }
        }
    }
    let state = terminal_state(&file);
    assert_eq!(state["terminals"]["t"]["serverId"], "test");
    assert_eq!(state["terminals"]["t"]["exitCode"], 0);
    assert_eq!(state["terminals"]["host-a/t"]["exitCode"], 7);
}

#[test]
fn live_terminals_do_not_take_saved_data_of_another_host() {
    let tmp = tempfile::tempdir().unwrap();
    let local = json!({"id":"t","label":"build","status":"exited","exitCode":0});
    let file = seed_terminal_state(&tmp, json!({"t":local}));
    for action in ["list", "wait", "kill"] {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let server = thread::spawn(move || {
            let mut ws = terminal_host(l, "host-b", json!([{"id":"t"}]));
            match action {
                "wait" => {
                    for _ in 0..2 {
                        receive(&mut ws);
                    }
                    send(
                        &mut ws,
                        json!({"type":"terminal_stream_exit","payload":{"terminalId":"t"}}),
                    );
                }
                "kill" => {
                    let request = receive(&mut ws);
                    send(
                        &mut ws,
                        json!({"type":"kill_terminal_response","payload":{
                            "requestId":request["message"]["requestId"],"success":true
                        }}),
                    );
                }
                _ => {}
            }
            ws
        });
        let mut cmd = isolated(&tmp);
        cmd.args(["term", action]);
        if action != "list" {
            cmd.arg("t");
        }
        let out = cmd.args(["--host", &url]).output().unwrap();
        server.join().unwrap();
        match action {
            "list" => {
                let row = &json_output(out)["items"][0];
                assert_eq!(row["label"], Value::Null);
                assert_eq!(row["exit_code"], Value::Null);
                assert_eq!(row["status"], "running");
            }
            "wait" => {
                let e = error_output(out, 11);
                assert!(
                    e["message"].as_str().unwrap().contains("exit code is unknown"),
                    "{e}"
                );
                let saved = &terminal_state(&file)["terminals"]["host-b/t"];
                assert_eq!(saved["serverId"], "host-b");
                assert_eq!(saved["exitCode"], Value::Null);
            }
            _ => {
                assert_eq!(json_output(out)["killed"], true);
                assert_eq!(
                    terminal_state(&file)["terminals"]["host-b/t"]["status"],
                    "killed"
                );
            }
        }
        assert_eq!(terminal_state(&file)["terminals"]["t"], local);
    }
}

#[test]
fn term_run_through_a_tunnel_does_not_use_local_paths() {
    for (server_id, local) in [("host-b", false), ("test", true)] {
        let tmp = tempfile::tempdir().unwrap();
        let file = seed_terminal_state(&tmp, json!({}));
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let server = thread::spawn(move || {
            let mut ws = identified(l, server_id);
            let request = receive(&mut ws)["message"].clone();
            assert_eq!(request["type"], "create_terminal_request");
            send(
                &mut ws,
                json!({"type":"create_terminal_response","payload":{
                    "requestId":request["requestId"],"terminal":{"id":"t"}
                }}),
            );
            request
        });
        let out = isolated(&tmp)
            .args(["term", "run", "--workspace", "w", "--host", &url, "--", "echo", "hi"])
            .output()
            .unwrap();
        let request = server.join().unwrap();
        assert_eq!(json_output(out)["id"], "t");
        let saved = &terminal_state(&file)["terminals"];
        if local {
            assert_ne!(request["cwd"], ".");
            assert_ne!(request["command"], "echo");
            assert_eq!(saved["t"]["serverId"], "test");
            assert!(saved["t"]["exitFile"].is_string());
        } else {
            assert_eq!(request["cwd"], ".");
            assert_eq!(request["command"], "echo");
            assert_eq!(request["args"], json!(["hi"]));
            assert_eq!(*saved, json!({}));
        }
    }
}

#[test]
fn events_bus_topics_list_tail_and_emit_round_trip_over_websocket() {
    // 1. events topics
    {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let server = thread::spawn(move || {
            let mut ws = daemon(l);
            let req = receive(&mut ws)["message"].clone();
            assert_eq!(req["type"], "events.catalog.request");
            send(
                &mut ws,
                json!({
                    "type": "events.catalog.response",
                    "payload": {
                        "requestId": req["requestId"],
                        "busEpoch": "epoch-1",
                        "topics": [{
                            "topic": "agent.turn.started",
                            "schemaVersion": 1,
                            "publishers": ["daemon"],
                            "activeSubscribers": 2,
                            "publishedCount": 5
                        }],
                        "ring": {
                            "busEpoch": "epoch-1",
                            "oldestSeq": 1,
                            "latestSeq": 5,
                            "capacity": 2048,
                            "buffered": 5
                        },
                        "activeSubscriptions": 2
                    }
                }),
            );
        });
        let out = isolated(&tmp)
            .args(["events", "topics", "--host", &url, "--json"])
            .output()
            .unwrap();
        server.join().unwrap();
        let body = json_output(out);
        assert_eq!(body["busEpoch"], "epoch-1");
        assert_eq!(body["topics"][0]["topic"], "agent.turn.started");
    }

    // 2. events list
    {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let server = thread::spawn(move || {
            let mut ws = daemon(l);
            let req = receive(&mut ws)["message"].clone();
            assert_eq!(req["type"], "events.list.request");
            assert_eq!(req["pattern"], "agent.*");
            assert_eq!(req["sinceSeq"], 3);
            assert_eq!(req["limit"], 10);
            send(
                &mut ws,
                json!({
                    "type": "events.list.response",
                    "payload": {
                        "requestId": req["requestId"],
                        "busEpoch": "epoch-1",
                        "scopeFilterFingerprint": "fp-1",
                        "events": [{
                            "seq": 4,
                            "eventId": "evt_4",
                            "topic": "agent.turn.started",
                            "source": { "kind": "daemon" },
                            "occurredAtMs": 1_700_000_000_000i64,
                            "schemaVersion": 1,
                            "redaction": "metadata_only",
                            "payload": { "ok": true }
                        }],
                        "ring": {
                            "busEpoch": "epoch-1",
                            "oldestSeq": 1,
                            "latestSeq": 4,
                            "capacity": 2048,
                            "buffered": 4
                        }
                    }
                }),
            );
        });
        let out = isolated(&tmp)
            .args(["events", "list", "agent.*", "--since", "3", "--limit", "10", "--host", &url, "--json"])
            .output()
            .unwrap();
        server.join().unwrap();
        let body = json_output(out);
        assert_eq!(body["events"][0]["seq"], 4);
        assert_eq!(body["scopeFilterFingerprint"], "fp-1");
    }

    // 3. events emit
    {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let server = thread::spawn(move || {
            let mut ws = daemon(l);
            let req = receive(&mut ws)["message"].clone();
            assert_eq!(req["type"], "events.emit.request");
            assert_eq!(req["topic"], "custom.cli.deploy");
            assert_eq!(req["payload"]["sha"], "abc123");
            send(
                &mut ws,
                json!({
                    "type": "events.emit.response",
                    "payload": {
                        "requestId": req["requestId"],
                        "event": {
                            "seq": 9,
                            "eventId": "evt_9",
                            "topic": "custom.cli.deploy",
                            "source": { "kind": "daemon" },
                            "occurredAtMs": 1_700_000_000_000i64,
                            "schemaVersion": 1,
                            "redaction": "redacted",
                            "payload": { "sha": "abc123" }
                        }
                    }
                }),
            );
        });
        let out = isolated(&tmp)
            .args([
                "events",
                "emit",
                "custom.cli.deploy",
                r#"{"sha":"abc123"}"#,
                "--host",
                &url,
                "--json",
            ])
            .output()
            .unwrap();
        server.join().unwrap();
        let body = json_output(out);
        assert_eq!(body["event"]["seq"], 9);
    }

    // 4. events tail streams events and lag control frames
    {
        let tmp = tempfile::tempdir().unwrap();
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = host(&l);
        let server = thread::spawn(move || {
            let mut ws = daemon(l);
            let req = receive(&mut ws)["message"].clone();
            assert_eq!(req["type"], "events.subscribe.request");
            assert_eq!(req["pattern"], "agent.*");
            send(
                &mut ws,
                json!({
                    "type": "events.subscribe.response",
                    "payload": {
                        "requestId": req["requestId"],
                        "subscriptionId": "sub-1",
                        "busEpoch": "epoch-1",
                        "generation": 0,
                        "scopeFilterFingerprint": "fp-1",
                        "patterns": ["agent.*"],
                        "ring": {
                            "busEpoch": "epoch-1",
                            "oldestSeq": 5,
                            "latestSeq": 5,
                            "capacity": 2048,
                            "buffered": 1
                        }
                    }
                }),
            );
            send(
                &mut ws,
                json!({
                    "type": "events.event",
                    "payload": {
                        "subscriptionId": "sub-1",
                        "event": {
                            "seq": 5,
                            "eventId": "evt_5",
                            "topic": "agent.turn.finished",
                            "source": { "kind": "daemon" },
                            "occurredAtMs": 1_700_000_000_000i64,
                            "schemaVersion": 1,
                            "redaction": "metadata_only",
                            "payload": { "status": "idle" }
                        }
                    }
                }),
            );
            ws.close(None).unwrap();
        });
        let out = isolated(&tmp)
            .args(["events", "tail", "agent.*", "--host", &url, "--json"])
            .output()
            .unwrap();
        server.join().unwrap();
        assert!(out.status.success(), "{out:?}");
        let lines: Vec<Value> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["seq"], 5);
        assert_eq!(lines[0]["topic"], "agent.turn.finished");
    }
}
