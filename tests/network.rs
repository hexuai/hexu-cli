//! Release checks through a SOCKS proxy, and against a server whose certificate comes from a private
//! authority, as a company proxy that inspects TLS presents one.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]
#![allow(deprecated, reason = "the ring provider, as hexu itself installs")]

use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use rustls::{ServerConfig, ServerConnection, StreamOwned, pki_types::PrivateKeyDer};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::{Command, Output},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};
use tempfile::TempDir;

const TAG: &str = "hexu-v900.1.2-3";

fn hexu(root: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_hexu"));
    cmd.env("HOME", root.path())
        .env("XDG_STATE_HOME", root.path().join("state"))
        .env("HEXU_PREFIX", root.path())
        .env("PASEO_HOME", root.path().join("daemon"));
    for name in [
        "http_proxy",
        "HTTP_PROXY",
        "https_proxy",
        "HTTPS_PROXY",
        "all_proxy",
        "ALL_PROXY",
        "no_proxy",
        "NO_PROXY",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "PASEO_HOST",
        "PASEO_PASSWORD",
        "HEXU_UPDATED",
    ] {
        cmd.env_remove(name);
    }
    cmd
}

fn check(cmd: &mut Command, github: &str) -> Output {
    cmd.env("HEXU_GITHUB", github)
        .args(["update", "--check", "--only", "hexu", "--json"])
        .output()
        .unwrap()
}

fn found(out: Output) {
    assert!(out.status.success(), "{out:?}");
    let json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["hexu_tag"], TAG, "{json}");
}

/// Answers one request: the release list, or the checksum of its asset.
fn releases(stream: &mut (impl Read + Write)) {
    let mut input = BufReader::new(&mut *stream);
    let mut request = String::new();
    loop {
        let mut line = String::new();
        // A client that rejects the certificate leaves before it sends anything.
        if input.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        if line == "\r\n" {
            break;
        }
        request.push_str(&line);
    }
    let body = if request
        .lines()
        .next()
        .is_some_and(|l| l.contains(".sha256"))
    {
        "0".repeat(64)
    } else {
        json!([{"tag_name": TAG, "assets": [{"name": "hexu-linux-x64"}]}]).to_string()
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    stream.flush().unwrap();
}

/// A private authority and the TLS settings of a server for `localhost` that it signed.
fn private_authority() -> (String, Arc<ServerConfig>) {
    let mut ca = CertificateParams::new(Vec::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let leaf = CertificateParams::new(vec!["localhost".into()])
        .unwrap()
        .signed_by(&key, &ca)
        .unwrap();
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf.der().clone()],
                PrivateKeyDer::Pkcs8(key.serialize_der().into()),
            )
            .unwrap();
    (ca.pem(), Arc::new(config))
}

fn tls(config: &Arc<ServerConfig>, stream: TcpStream) -> StreamOwned<ServerConnection, TcpStream> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    StreamOwned::new(ServerConnection::new(config.clone()).unwrap(), stream)
}

#[test]
fn a_release_check_trusts_the_certificates_of_the_system() {
    let root = tempfile::tempdir().unwrap();
    let (ca, config) = private_authority();
    let file = root.path().join("ca.pem");
    std::fs::write(&file, ca).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let github = format!(
        "https://localhost:{}",
        listener.local_addr().unwrap().port()
    );
    thread::spawn(move || {
        for stream in listener.incoming() {
            releases(&mut tls(&config, stream.unwrap()));
        }
    });

    found(check(hexu(&root).env("SSL_CERT_FILE", &file), &github));

    let out = check(&mut hexu(&root), &github);
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("is not trusted"), "{stderr}");
    assert!(stderr.contains("SSL_CERT_FILE"), "{stderr}");
}

#[test]
fn a_secure_websocket_trusts_the_certificates_of_the_system() {
    let root = tempfile::tempdir().unwrap();
    let (ca, config) = private_authority();
    let file = root.path().join("ca.pem");
    std::fs::write(&file, ca).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!(
        "wss://localhost:{}/ws",
        listener.local_addr().unwrap().port()
    );
    let server = thread::spawn(move || {
        let stream = listener.accept().unwrap().0;
        let mut ws = tungstenite::accept(tls(&config, stream)).unwrap();
        let receive = |ws: &mut tungstenite::WebSocket<_>| -> Value {
            serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap()
        };
        let send = |ws: &mut tungstenite::WebSocket<_>, value: Value| {
            ws.send(tungstenite::Message::text(value.to_string()))
                .unwrap()
        };
        assert_eq!(receive(&mut ws)["type"], "hello");
        send(
            &mut ws,
            json!({"type":"status","payload":{"status":"server_info","serverId":"test"}}),
        );
        let request = receive(&mut ws);
        send(
            &mut ws,
            json!({"type":"list_terminals_response","payload":{"requestId":request["message"]["requestId"],"terminals":[]}}),
        );
    });

    let out = hexu(&root)
        .env("SSL_CERT_FILE", &file)
        .args(["term", "list", "--host", &host])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    server.join().unwrap();
}

#[test]
fn a_release_check_goes_through_a_socks5h_proxy_that_resolves_the_name() {
    let root = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let proxy = format!("socks5h://{}", listener.local_addr().unwrap());
    let (sender, asked) = mpsc::channel();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut head = [0; 2];
            stream.read_exact(&mut head).unwrap();
            stream.read_exact(&mut vec![0; head[1].into()]).unwrap();
            stream.write_all(&[5, 0]).unwrap();
            let mut request = [0; 5];
            stream.read_exact(&mut request).unwrap();
            // Address type 3 is a name for the proxy to resolve.
            assert_eq!(request[..4], [5, 1, 0, 3]);
            let mut name = vec![0; request[4].into()];
            stream.read_exact(&mut name).unwrap();
            stream.read_exact(&mut [0; 2]).unwrap();
            sender.send(String::from_utf8(name).unwrap()).unwrap();
            stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
            releases(&mut stream);
        }
    });

    found(check(
        hexu(&root).env("ALL_PROXY", &proxy),
        "http://hexu.invalid",
    ));
    assert_eq!(asked.try_recv().unwrap(), "hexu.invalid");
}

#[test]
fn an_unusable_proxy_is_named() {
    let root = tempfile::tempdir().unwrap();

    let out = check(
        hexu(&root).env("ALL_PROXY", "socks5h://127.0.0.1:1"),
        "http://hexu.invalid",
    );
    assert_eq!(out.status.code(), Some(5), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("through the proxy in ALL_PROXY"),
        "{stderr}"
    );

    let out = check(
        hexu(&root).env("ALL_PROXY", "ftp://me:secret@proxy"),
        "http://hexu.invalid",
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ALL_PROXY is not a proxy address"),
        "{stderr}"
    );
    assert!(!stderr.contains("secret"), "{stderr}");
}
