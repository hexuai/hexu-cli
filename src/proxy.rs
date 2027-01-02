use super::*;

const DEFAULT_PORT: u16 = 17922;

fn config_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn run(c: &Cli, paths: &Paths) -> Result {
    let enabled_override = match c.command.as_str() {
        "proxy enable" => Some(true),
        "proxy disable" => Some(false),
        _ => None,
    };
    let path = paths.home.join("config.json");
    let original = config_bytes(&path)?;
    let mut config: Json = match &original {
        Some(raw) => serde_json::from_slice(raw.strip_prefix(b"\xef\xbb\xbf").unwrap_or(raw))
            .map_err(|_| error("parse", "daemon config.json contains invalid JSON"))?,
        None => json!({}),
    };
    let root = config
        .as_object_mut()
        .ok_or_else(|| error("parse", "daemon config.json must contain an object"))?;
    let empty = json!({});
    let proxy = root
        .get("proxy")
        .unwrap_or(&empty)
        .as_object()
        .ok_or_else(|| error("parse", "proxy must contain an object"))?;
    let current = match proxy.get("enabled") {
        Some(value) => value
            .as_bool()
            .ok_or_else(|| error("parse", "proxy.enabled must be a boolean"))?,
        None => false,
    };
    let port = match proxy.get("port") {
        Some(value) => value
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .filter(|port| *port != 0)
            .ok_or_else(|| error("parse", "proxy.port must be an integer from 1 to 65535"))?,
        None => DEFAULT_PORT,
    };
    let enabled = enabled_override.unwrap_or(current);
    let changed = enabled != current;
    if changed {
        config["proxy"]["enabled"] = json!(enabled);
        let updated = format!("{config:#}\n");
        if !files::atomic_if(
            &path,
            0o600,
            |file| file.write_all(updated.as_bytes()),
            || Ok(config_bytes(&path)? == original),
        )? {
            return Err(error("conflict", "daemon config changed during the update")
                .hint("run the proxy command again"));
        }
    }
    let base_url = format!("http://127.0.0.1:{port}/v1");
    let state = if enabled { "enabled" } else { "disabled" };
    let instruction = if changed {
        "\nStart or restart the daemon to apply this change."
    } else {
        ""
    };
    c.emit(
        json!({ "enabled": enabled, "base_url": base_url, "changed": changed }),
        format!("Proxy configured {state} at {base_url}{instruction}"),
    )
}
