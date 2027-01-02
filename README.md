# hexu-cli

The command-line manager and platform installers for **hexu**, a fast native workspace for all your coding agents.

`hexu` installs, updates, migrates, and manages hexu components (`hexu`, `hexu-ui`, and `hexu-server`), plugins, skills, and SSH hosts across Linux, macOS, and Windows.

Website: [https://hexu.ai](https://hexu.ai)

## Install

### Linux and macOS

```sh
curl -fsSL https://hexu.ai/install.sh | sh
```

Follow the printed commands to set up your shell and start Hexu. If a server build is unavailable for your system, the installer prints a command you can run once a build is published. Run the `hexu` command from your custom install to use that prefix. Set `HEXU_PREFIX` to select a different prefix explicitly.

### Windows

Download `hexu-installer-windows-x64.exe` and its `.sha256` file from [`hexuai/hexu` Releases](https://github.com/hexuai/hexu/releases). Follow the [Windows setup guide](https://github.com/hexuai/hexu/blob/main/docs/user/getting-started.md#windows-x64) to verify and run it.

### Run from source

Build and test from a checkout using `gust` (or plain `cargo`):

```sh
git clone https://github.com/hexuai/hexu-cli.git
cd hexu-cli
gust cargo test --locked -j 64
gust cargo build --release --locked --bin hexu -j 64
```

## Networks

Release checks and downloads trust the system's root certificates as well as Mozilla's. Behind a proxy that inspects TLS, add its root certificate to the system store or name it in `SSL_CERT_FILE`.

They use the proxy in `HTTPS_PROXY` or `ALL_PROXY`: `http://`, `https://`, `socks5://`, or `socks5h://`, which lets the proxy resolve names. Hosts in `NO_PROXY` and this computer go direct. A `wss://` daemon connection trusts the same certificates and uses no proxy.

## Components

| Path | Role |
| --- | --- |
| `src/` | `hexu` portable Rust CLI (zero GUI dependencies) |
| `skills/` | First-class bundled hexu agent skills (`hexu`, `hexu-advisor`, `hexu-committee`, `hexu-handoff`, `hexu-help`, `hexu-plugin`) |
| `install.sh` | POSIX installer script for Linux and macOS |
| `PKGBUILD` | Arch Linux packaging recipe |

## Common commands

| Command | Action |
| --- | --- |
| `hexu install` | Install `hexu-server`. Also installs the desktop app on Linux x64 and Windows x64 |
| `hexu update --check` | Check for newer `hexu`, `hexu-ui`, and `hexu-server` releases |
| `hexu status` | Inspect installed binaries, running service, and cgroup limits |
| `hexu proxy status` / `hexu proxy enable` / `hexu proxy disable` | Inspect the loopback proxy URL or change its setting for the next daemon start |
| `hexu doctor` | [Find problems](docs/user/doctor.md) with the service, saved hosts, plugins and launchers, and how to fix them |
| `hexu skills install --all` | Install bundled Hexu skills into agent tool directories |
| `hexu ssh <host>` | Forward and connect to a remote Hexu server over SSH |

## Releases

`hexu-v*` releases contain the CLI. The Windows installer has its own `hexu-installer-v*` releases in `hexuai/hexu`. The UI and Tokio server gateway publish on [independent release tracks](docs/architecture.md#component-releases).

## Documentation

- [Documentation index](docs/README.md)
- [Architecture](docs/architecture.md)
- [Development guide](docs/development.md)
- [Agent guidelines](AGENTS.md)

## Related repositories

- [hexuai/hexu](https://github.com/hexuai/hexu): umbrella documentation, plugins, and examples
- [hexuai/hexu-ui](https://github.com/hexuai/hexu-ui): native desktop, web, and mobile UI
- [hexuai/hexu-server](https://github.com/hexuai/hexu-server): Tokio gateway and self-extracting server bundle
- [hexuai/hexu-paseo](https://github.com/hexuai/hexu-paseo): Paseo backend runtime
