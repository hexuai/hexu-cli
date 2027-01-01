# hexu-cli

The command-line manager and platform installers for **hexu**, a fast native workspace for all your coding agents.

`hexu` installs, updates, migrates, and manages hexu components (`hexu`, `hexu-ui`, and `hexu-server`), plugins, skills, and SSH hosts across Linux, macOS, and Windows.

Website: [https://hexu.ai](https://hexu.ai)

## Install

### Linux and macOS

```sh
curl -fsSL https://hexu.ai/install.sh | sh
```

### Windows

Download `hexu-installer-windows-x64.exe` from [Releases](https://github.com/maci0/hexu-cli/releases) and run it to install `hexu` and `hexu-ui`.

### Run from source

Build and test from a checkout using `gust` (or plain `cargo`):

```sh
git clone https://github.com/maci0/hexu-cli.git
cd hexu-cli
HOME=/home/maci gust cargo test --locked -j 64
HOME=/home/maci gust cargo build --release --locked --bin hexu -j 64
```

## Components

| Path | Role |
| --- | --- |
| `src/` | `hexu` portable Rust CLI (zero GUI dependencies) |
| `installer/` | Standalone Windows GUI installer crate (`hexu-installer-windows-x64.exe`) |
| `skills/` | First-class bundled hexu agent skills (`hexu`, `hexu-advisor`, `hexu-committee`, `hexu-handoff`, `hexu-help`, `hexu-plugin`) |
| `install.sh` | POSIX installer script for Linux and macOS |
| `PKGBUILD` | Arch Linux packaging recipe |

## Common commands

| Command | Action |
| --- | --- |
| `hexu install` | Install `hexu-ui` and the local background service |
| `hexu update --check` | Check for newer `hexu`, `hexu-ui`, and `hexu-server` releases |
| `hexu status` | Inspect installed binaries, running service, and cgroup limits |
| `hexu skills sync` | Sync bundled hexu skills into agent tool directories |
| `hexu ssh <host>` | Forward and connect to a remote hexu backend over SSH |

## Backends

`hexu` manages backends through one CLI interface. Today it integrates with the `hexu-paseo` backend via `hexu-server`, while keeping commands and home layout (`~/.hexu/<backend>`) ready for additional backends.

## Documentation

- [Documentation index](docs/README.md)
- [Architecture](docs/architecture.md)
- [Development guide](docs/development.md)
- [Agent guidelines](AGENTS.md)

## Related repositories

- [maci0/hexu](https://github.com/maci0/hexu): umbrella documentation, plugins, and examples
- [maci0/hexu-ui](https://github.com/maci0/hexu-ui): native desktop, web, and mobile UI
- [maci0/hexu-server](https://github.com/maci0/hexu-server): native background service and Porffor AOT packaging
- [maci0/hexu-paseo](https://github.com/maci0/hexu-paseo): Paseo backend runtime
