# Architecture

`hexu-cli` owns the user-facing command line, Windows installer, update lifecycle, skill distribution, and SSH host bootstrapping for Hexu.

## Crate split

The repository keeps the portable CLI and the Windows GUI installer in separate Rust crates.

| Crate | Manifest | Release assets |
| --- | --- | --- |
| `hexu` | [Cargo.toml](../Cargo.toml) | `hexu-linux-x64`, `hexu-windows-x64.exe`, `hexu-darwin-{arm64,x64}` |
| `hexu-installer` | [installer/Cargo.toml](../installer/Cargo.toml) | Builds `hexu-installer.exe`, published as `hexu-installer-windows-x64.exe` |

## Component releases

The installer and updater resolve each component from its own repository and tag series.

| Release repository | Tag series | Delivers |
| --- | --- | --- |
| [hexuai/hexu-cli](https://github.com/hexuai/hexu-cli/releases) | `hexu-v*` | CLI and Windows installer |
| [hexuai/hexu-ui](https://github.com/hexuai/hexu-ui/releases) | `hexu-ui-v*` | UI programs. Releases up to 1.1.17 also have the desktop packages |
| [hexuai/hexu](https://github.com/hexuai/hexu/releases) | `hexu-packages-v*` | Desktop packages of the `hexu-ui-v*` release with the same version: AppImage, Flatpak and macOS disk image |
| [hexuai/hexu-server](https://github.com/hexuai/hexu-server/releases) | `hexu-server-v*` | Self-extracting bundle with the gateway, sibling backend binaries, and bundled plugins |

`hexu-server-v1.0.0` is the gateway release tag. The bundled `hexu-paseo` backend comes from the fork's `0.23.2-tp` line and has its own version. `hexu update --check` shows available component updates.

The updater and `install.sh` take the AppImage and the macOS app from the newest version in either of the two repositories, and from `hexuai/hexu` if both have it. They record and report it as `hexu-ui-v*`, which is the name that hexu-ui compares after an update.

## Managed server

The CLI installs and manages the `hexu-server` service. In Hexu 1.0, that service runs `hexu-server daemon run`. On the default TCP path, the standalone Tokio gateway listens on `127.0.0.1:6767` and forwards traffic to the active backend on a private local endpoint. SSH connections target the server on the remote host.

```mermaid
flowchart LR
    CLI["hexu CLI"] -->|"Install and manage"| Gateway["hexu-server daemon run: Tokio gateway"]
    Installer["Windows installer"] -->|"Install"| Gateway
    Gateway <-->|"Private local endpoint"| Backend["Active backend: hexu-paseo in 1.0"]
```

`hexu service install` registers the service with the service manager of the system. It starts at the next login, or now with `hexu service start`. `hexu install` does not register it.

| System | Service | Program |
| --- | --- | --- |
| Linux | systemd user unit `hexu.service` | `$HEXU_PREFIX/bin/hexu-server` |
| macOS | LaunchAgent `ai.hexu.service` | `$HEXU_PREFIX/opt/hexu/current/hexu-server` |
| Windows | scheduled task `hexu` | `hexu.exe start` |

The LaunchAgent sets `HOME` and a `PATH` with `~/.local/bin` and Homebrew, because launchd provides neither folder. Like the systemd unit, it starts the daemon again after a failure, but not after `hexu stop`. `hexu migrate --fix` updates units and agents of earlier versions, which name `bin/hexud`.

In 1.0 the Paseo backend still handles wire protocol, authentication, and pairing. The server's `Backend` trait gives the CLI and installer a stable service entry point as more backends are added. See the [server architecture](https://github.com/hexuai/hexu-server/blob/main/docs/architecture.md) for launcher, forwarding, and process ownership.

## Crash records

A panic of the CLI writes one JSON record per distinct crash to `~/.hexu/ui/crashes` (`$HEXU_HOME/ui/crashes`), with mode `0600`. hexu-ui shows it as a crash of the `hexu-cli` component. The record has the version, release tag, command name without arguments, source location, and the names of the CLI's own functions. Panic messages are reduced to a fixed list, so no argument or path gets into the record.

## Compile-time assets

- `src/commands.json` is deflate-compressed by `build.rs` into `OUT_DIR/commands.json.deflate` for `hexu schema` and help output.
- `VERSION` defines the base CLI version; `HEXU_RELEASE_TAG` overrides it for tagged release builds (`hexu-vX.Y.Z[-N]`).
- `skills/` holds first-class Hexu skills embedded by `build.rs`. `ui-skills/` holds UI skill snapshots referenced by `src/skills/catalog.rs`. A sibling `../hexu-paseo/skills` checkout or `HEXU_PASEO_DIR` adds compatibility skills.

## Install and home layout

- Binaries install under `$HEXU_PREFIX/bin` (default `~/.local/bin`) with versioned service directories under `$HEXU_PREFIX/opt/hexu/`. `bin/hexu-server` runs the active release. An existing `bin/hexud` link, its former name, keeps working, but new installations have none.
- State lives under `~/.hexu` (`HEXU_HOME`): `config.json` holds CLI settings, `ui/` belongs to hexu-ui, and `server/<backend>` is the home of a daemon backend.
- `~/.hexu/server/paseo` and `~/.paseo` are one folder, so `hexu-server` and upstream Paseo can take turns on the same database, keys, settings, and plugins (`src/install_shared/paseo_home.rs`). Whichever exists first is the folder, and the other links to it. `hexu` passes, stores, and shows `~/.hexu/server/paseo`.
- Home precedence: `--home`, `$HEXU_HOME/server/paseo`, `PASEO_HOME`, `~/.hexu/server/paseo`. With both variables set, `$HEXU_HOME/server/paseo` shares the folder that `PASEO_HOME` names.
- `~/.hexu/paseo`, the link of hexu 1.1.10 and older, still selects the folder when `~/.hexu/server/paseo` is created.
- Updates verify SHA-256 checksums before atomic replacement and record known-good versions so failed starts roll back cleanly.
- Windows neither overwrites nor deletes a running program. `replace` in `src/files.rs` gives it a second name, such as `.hexu-ui.exe.0.old`, and then renames the new one over the first. The next update, or the next start of an installed hexu-ui, deletes the old ones that no longer run.
- Each release of the service and UI has a folder of its own. On Windows an update also points the Start Menu, taskbar and desktop shortcuts of hexu-ui at the new one (`src/retarget-shortcuts.ps1`).

## Release verification

Every release artifact ships alongside a `.sha256` file and a consolidated `SHA256SUMS` manifest. Linux x64 builds target static `x86_64-unknown-linux-musl` using `SYS_renameat2` for atomic directory swaps.
