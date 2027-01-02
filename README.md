# hexu-cli

Install, update, migrate, diagnose, and control **hexu** components (`hexu`, `hexu-ui`, and `hexu-server`), plugins, skills, headless turns, and SSH hosts across Linux, macOS, and Windows from one portable Rust CLI.

Website: [https://hexu.ai](https://hexu.ai)

## Install

### Linux and macOS

```sh
curl -fsSL https://hexu.ai/install.sh | sh
```

Follow the printed commands to set up your shell and start Hexu. If a server build is unavailable for your system, the installer prints a command you can run once a build is published. Run the `hexu` command from your custom install to use that prefix. Set `HEXU_PREFIX` to select a different prefix explicitly.

On **Linux x64**, you can alternatively download the 3.7 MB static musl GUI installer (`hexu-installer-linux-x64`) from [`hexuai/hexu` unified desktop releases (`hexu-packages-v*`)](https://github.com/hexuai/hexu/releases).

### Windows

Download `hexu-installer-windows-x64.exe` and its `.sha256` file from [`hexuai/hexu` Releases (`hexu-packages-v*`)](https://github.com/hexuai/hexu/releases). Follow the [Windows setup guide](https://github.com/hexuai/hexu/blob/main/docs/user/getting-started.md#windows-x64) to verify and run it.

### Run from source

Build and test from a checkout using `gust` (or plain `cargo`):

```sh
git clone https://github.com/hexuai/hexu-cli.git
cd hexu-cli
gust cargo test --locked -j 64
gust cargo build --release --locked --bin hexu -j 64
```

## Common commands

Run `hexu help <command>` or `hexu schema <command>` for exact flags and JSON output schemas.

| Command | Action |
| --- | --- |
| `hexu install` | Install `hexu-server` (and the desktop app on Linux x64 and Windows x64) |
| `hexu update --check` | Check for newer `hexu`, `hexu-ui`, and `hexu-server` releases |
| `hexu update --apply` / `hexu restart` | Upgrade or restart the local daemon using warm handover when supported, rolling back automatically on warm-up failure |
| `hexu status` | Inspect installed binaries, running service, health, and Linux cgroup limits |
| `hexu doctor` | [Diagnose problems](docs/user/doctor.md) with services, saved hosts, plugins, skills, and launchers, with scoped fix commands |
| `hexu plugins validate [path]` | [Validate plugin manifests](docs/user/plugin-validation.md) and WASM ABI 1 / source entry files locally or in CI |
| `hexu config set directory-shadows <json>` | [Hide or redirect directories on Linux](docs/user/directory-shadows.md) globally or per workspace |
| `hexu proxy status\|enable\|disable` | Inspect the loopback proxy URL or toggle it for the next daemon start |
| `hexu headless --provider <p>` / `--resume <id>` | [Run or resume a turn from stdin](docs/headless.md) with NDJSON stdout |
| `hexu skills install --all` | Install bundled Hexu skills into agent tool directories |
| `hexu ssh <host>` | Forward and connect to a remote Hexu server over SSH |

## Environment variables

| Variable | Purpose |
| --- | --- |
| `HEXU_HOME` | Override Hexu state directory (default `~/.hexu`; backend home resolves to `$HEXU_HOME/server/paseo`) |
| `HEXU_PREFIX` | Override installation prefix for `bin/` and `opt/hexu/` (default `~/.local` or the invoked binary's prefix) |
| `PASEO_HOME` | Explicit daemon backend home (overridden by `--home` and linked when combined with `HEXU_HOME`) |
| `PASEO_HOST` / `PASEO_PASSWORD` | Target daemon WebSocket/socket endpoint and optional password for `term`, `events`, `headless`, and `pair` |
| `HEXU_START_WINDOW` | Startup and warm-handover readiness timeout in seconds (default `120`) |
| `HEXU_SSH_CONFIG` | Alternate OpenSSH config path for `hexu ssh` |
| `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`, `SSL_CERT_FILE` | Proxy and custom root CA settings for release checks and downloads |
| `NO_COLOR`, `CLICOLOR`, `CLICOLOR_FORCE` | Control ANSI color output on terminals |

## Networks

Release checks and downloads trust the system's root certificates as well as Mozilla's. Behind a proxy that inspects TLS, add its root certificate to the system store or name it in `SSL_CERT_FILE`.

Downloads use the proxy in `HTTPS_PROXY` or `ALL_PROXY`: `http://`, `https://`, `socks5://`, or `socks5h://` (which lets the proxy resolve hostnames). Hosts in `NO_PROXY` and loopback go direct. A `wss://` daemon connection trusts the same certificates and uses no proxy.

## Components

| Path | Role |
| --- | --- |
| `src/` | `hexu` portable Rust CLI (zero GUI dependencies) |
| `skills/` | First-class bundled Hexu agent skills (`hexu`, `hexu-advisor`, `hexu-committee`, `hexu-handoff`, `hexu-help`, `hexu-plugin`) |
| `install.sh` | POSIX installer script for Linux and macOS |
| `PKGBUILD` | Arch Linux packaging recipe |

## Releases

`hexu-v*` releases contain the CLI. Unified `hexu-packages-v*` releases in `hexuai/hexu` ship the Linux static musl GUI installer, Windows GUI installer, AppImage, Flatpak, and universal macOS DMG together. See [component releases](docs/architecture.md#component-releases).

## Documentation

- [Documentation index](docs/README.md)
- [Architecture and warm-handover lifecycle](docs/architecture.md)
- [Headless CLI and update channels](docs/headless.md)
- [hexu doctor findings](docs/user/doctor.md)
- [Directory shadows on Linux](docs/user/directory-shadows.md)
- [Plugin manifest validation](docs/user/plugin-validation.md)
- [Development guide](docs/development.md)
- [Agent guidelines](AGENTS.md)

## Related repositories

- [hexuai/hexu](https://github.com/hexuai/hexu): umbrella documentation, bundled plugins, GUI installers, unified desktop releases, and examples
- [hexuai/hexu-ui](https://github.com/hexuai/hexu-ui): native desktop, web, and mobile-shared UI
- [hexuai/hexu-server](https://github.com/hexuai/hexu-server): Tokio gateway, warm-handover controller, WASM plugin host, and self-extracting server bundle
- [hexuai/hexu-core](https://github.com/hexuai/hexu-core): shared Rust crates and contracts
- [hexuai/hexu-paseo](https://github.com/hexuai/hexu-paseo): Paseo backend runtime
- [hexuai/hexu-plugins](https://github.com/hexuai/hexu-plugins): SHA-pinned community Plugin Shop
