//! What outgoing connections trust, and the proxy they go through.

use super::*;
use std::sync::{Arc, OnceLock};
use ureq::tls::{Certificate, RootCerts, TlsConfig};

/// The root certificates of this system plus Mozilla's. The system ones hold what a company proxy
/// that inspects TLS signs with, and Mozilla's cover a system with an empty or partial store.
/// `SSL_CERT_FILE` and `SSL_CERT_DIR` take the place of the system's.
fn roots() -> Arc<Vec<Certificate<'static>>> {
    static ROOTS: OnceLock<Arc<Vec<Certificate<'static>>>> = OnceLock::new();
    ROOTS
        .get_or_init(|| {
            let system = rustls_native_certs::load_native_certs().certs;
            Arc::new(
                system
                    .iter()
                    .chain(webpki_root_certs::TLS_SERVER_ROOT_CERTS)
                    .map(|c| Certificate::from_der(c.as_ref()).to_owned())
                    .collect(),
            )
        })
        .clone()
}

/// The trust of an HTTPS request.
pub fn tls() -> TlsConfig {
    TlsConfig::builder()
        .root_certs(RootCerts::Specific(roots()))
        .build()
}

/// The same trust for a WebSocket.
pub fn websocket() -> Arc<rustls::ClientConfig> {
    let mut store = rustls::RootCertStore::empty();
    store.add_parsable_certificates(roots().iter().map(|c| c.der().to_vec().into()));
    let provider = rustls::crypto::CryptoProvider::get_default()
        .expect("main installs the TLS provider")
        .clone();
    Arc::new(
        rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("ring has the default TLS versions")
            .with_root_certificates(store)
            .with_no_client_auth(),
    )
}

/// The proxy that the environment names for `url`, read as curl reads it: the variable of the URL's
/// scheme, then `ALL_PROXY`. `NO_PROXY` and this computer go direct. An `https` URL falls back to
/// `HTTP_PROXY`, which curl ignores there. The error is the name of a variable with an unusable value.
fn from_env(
    url: &str,
    var: impl Fn(&str) -> Option<String>,
) -> std::result::Result<Option<(&'static str, ureq::Proxy)>, &'static str> {
    let names: &[&'static str] = if url.starts_with("http://") {
        &["http_proxy", "all_proxy", "ALL_PROXY"]
    } else {
        &[
            "https_proxy",
            "HTTPS_PROXY",
            "all_proxy",
            "ALL_PROXY",
            "http_proxy",
            "HTTP_PROXY",
        ]
    };
    let Some((name, value)) = names.iter().find_map(|&n| Some((n, var(n)?))) else {
        return Ok(None);
    };
    let parsed = ureq::Proxy::new(&value).map_err(|_| name)?;
    let mut proxy = ureq::Proxy::builder(parsed.protocol())
        .host(parsed.host())
        .port(parsed.port());
    if let Some(user) = parsed.username() {
        proxy = proxy.username(user);
    }
    if let Some(password) = parsed.password() {
        proxy = proxy.password(password);
    }
    let direct = var("no_proxy")
        .or_else(|| var("NO_PROXY"))
        .unwrap_or_default();
    for entry in ["localhost", "127.0.0.1", "::1"]
        .into_iter()
        .chain(direct.split(',').map(str::trim))
    {
        if entry == "*" {
            proxy = proxy.no_proxy(entry);
            continue;
        }
        // As in curl, a name covers its subdomains.
        let host = entry.trim_start_matches('*').trim_start_matches('.');
        if !host.is_empty() {
            proxy = proxy.no_proxy(host).no_proxy(&format!(".{host}"));
        }
    }
    Ok(Some((name, proxy.build().map_err(|_| name)?)))
}

/// The proxy of the environment for `url` and the variable that names it.
pub fn proxy(url: &str) -> Result<Option<(&'static str, ureq::Proxy)>> {
    from_env(url, var).map_err(|name| {
        error("usage", format!("{name} is not a proxy address"))
            .hint("use http://, https://, socks5:// or socks5h:// with a host and port")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GITHUB: &str = "https://github.com/a";

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| v.to_string())
        }
    }

    fn pick(url: &str, pairs: &[(&str, &str)]) -> Option<(&'static str, ureq::Proxy)> {
        from_env(url, env(pairs)).unwrap()
    }

    #[test]
    fn the_variable_of_the_scheme_comes_before_all_proxy() {
        let pairs = [
            ("ALL_PROXY", "socks5://all:1"),
            ("HTTPS_PROXY", "http://tls:2"),
            ("http_proxy", "http://plain:3"),
        ];
        assert_eq!(pick(GITHUB, &pairs).unwrap().0, "HTTPS_PROXY");
        assert_eq!(pick("http://example.com", &pairs).unwrap().0, "http_proxy");
        let only_plain = [("HTTP_PROXY", "http://plain:3")];
        assert_eq!(pick(GITHUB, &only_plain).unwrap().0, "HTTP_PROXY");
        assert!(pick("http://example.com", &only_plain).is_none());
        assert!(pick(GITHUB, &[]).is_none());
    }

    #[test]
    fn socks5_resolves_here_and_socks5h_at_the_proxy() {
        for (value, protocol, local) in [
            ("socks5://proxy:9050", ureq::ProxyProtocol::Socks5, true),
            ("socks5h://proxy:9050", ureq::ProxyProtocol::Socks5h, false),
        ] {
            let (_, p) = pick(GITHUB, &[("all_proxy", value)]).unwrap();
            assert_eq!((p.protocol(), p.resolve_target()), (protocol, local));
            assert_eq!((p.host(), p.port()), ("proxy", 9050));
        }
        let (_, p) = pick(GITHUB, &[("all_proxy", "socks5h://me:p%40ss@proxy")]).unwrap();
        assert_eq!(
            (p.username(), p.password(), p.port()),
            (Some("me"), Some("p@ss"), 1080)
        );
    }

    #[test]
    fn no_proxy_and_this_computer_go_direct() {
        let pairs = [
            ("ALL_PROXY", "http://proxy:1"),
            ("NO_PROXY", "corp.example, .lan,*.intern"),
        ];
        let (_, p) = pick(GITHUB, &pairs).unwrap();
        let direct = |url: &str| p.is_no_proxy(&url.parse().unwrap());
        for url in [
            "https://corp.example/a",
            "https://git.corp.example/a",
            "https://box.lan/a",
            "https://a.intern/a",
            "http://127.0.0.1:9/a",
            "http://localhost/a",
            "http://[::1]:9/a",
        ] {
            assert!(direct(url), "{url}");
        }
        for url in [
            GITHUB,
            "https://notcorp.example/a",
            "https://localhost.example/a",
        ] {
            assert!(!direct(url), "{url}");
        }
    }

    #[test]
    fn an_unusable_value_names_the_variable_and_not_the_value() {
        for value in ["ftp://me:secret@proxy", "http://"] {
            let pairs = [("HTTPS_PROXY", value)];
            assert_eq!(from_env(GITHUB, env(&pairs)).unwrap_err(), "HTTPS_PROXY");
        }
    }
}
