# Architecture

`hexu-cli` owns the command line, component update and warm-handover lifecycle, user service management, skill distribution, plugin validation, and SSH host setup for Hexu.

## Build ownership

The portable CLI builds from [Cargo.toml](../Cargo.toml). The [GUI installer crate](https://github.com/hexuai/hexu/tree/main/installer) lives in `hexuai/hexu` and publishes both `hexu-installer-windows-x64.exe` (Windows x64) and `hexu-installer-linux-x64` (3.7 MB static musl Linux x64 binary with Wayland/X11 GUI and headless fallback) in unified `hexu-packages-v*` releases.

## Component releases

The installer and updater resolve each component from its own repository and tag series:

| Release repository | Tag series | Delivers |
| --- | --- | --- |
| [hexuai/hexu-cli](https://github.com/hexuai/hexu-cli/releases) | `hexu-v*` | Standalone CLI binaries and checksums |
| [hexuai/hexu-ui](https://github.com/hexuai/hexu-ui/releases) | `hexu-ui-v*` | Raw UI binaries (releases through 1.1.17 also carried desktop packages) |
| [hexuai/hexu](https://github.com/hexuai/hexu/releases) | `hexu-packages-v*` | Static musl Linux GUI installer, Windows GUI installer, Linux AppImage and Flatpak, and universal macOS DMG for the matching `hexu-ui-v*` release (the DMG can arrive after Windows and Linux) |
| [hexuai/hexu-server](https://github.com/hexuai/hexu-server/releases) | `hexu-server-v*` | Self-extracting bundle with the Tokio gateway, warm-handover controller, sibling backend binaries, and bundled plugins |

The gateway and its bundled `hexu-paseo` backend have separate versions. Run `hexu update --check` to see available component updates.

The updater and `install.sh` take the AppImage and the macOS app from the newest version in either `hexuai/hexu` or `hexuai/hexu-ui`, preferring `hexuai/hexu` when both publish the same version. They record and report it as `hexu-ui-v*`, which matches the tag format `hexu-ui` compares after an update.

## Managed server and warm handover

The CLI installs and manages the `hexu-server` service. In Hexu 1.0, that service runs `hexu-server daemon run`. On the default TCP path, the standalone Tokio gateway listens on `127.0.0.1:6767` and forwards traffic to the active backend on a private local endpoint. SSH connections target the server on the remote host.

```mermaid
flowchart LR
    CLI["hexu CLI"] -->|"Install, update, handover"| Gateway["hexu-server daemon run: Tokio gateway"]
    Installer["Linux & Windows GUI installers"] -->|"Install"| Gateway
    Gateway <-->|"Private local endpoint"| Backend["Active backend: hexu-paseo in 1.0"]
```

### Warm-handover updates and restarts (`src/daemon.rs`)

When `hexu restart` or `hexu update --apply` replaces a running local `hexu-server` from the same installation:

1. `hexu` checks `<home>/handover.json` to confirm the running daemon PID advertises a live warm-handover endpoint and token.
2. If available, `hexu` invokes `hexu-server daemon handover --home <home> --binary <bin> --timeout <HEXU_START_WINDOW> --json`. The replacement gateway warms in the background before cutover.
3. **Rollback on warm-up failure:** If the replacement crashes or fails readiness, the running gateway stays active with zero dropped live traffic, `hexu` restores the previous `current` release link, and `hexu update` skips the bad release until a newer tag ships.
4. **Atomic cutover:** Once ready, the listening socket transfers on Unix via `SCM_RIGHTS` (or rebinds on Windows), `systemd` receives `MAINPID` and `READY=1` via `sd_notify`, and established WebSocket clients receive a `daemon_handover` notice and close `1012` so `hexu-ui` reconnects immediately to the replacement gateway.
5. **Fallback:** If the running daemon does not expose a live handover endpoint (older releases or foreign installations), `hexu` falls back to a standard restart.

### User service registration

`hexu service install` registers the service with the system service manager. It starts at the next login, or immediately with `hexu service start`. `hexu install` does not register it.

| System | Service | Program and supervision |
| --- | --- | --- |
| Linux | systemd user unit `hexu.service` | `$HEXU_PREFIX/bin/hexu-server daemon run --home <dir>` (`Type=notify`, `NotifyAccess=all`, `KillMode=process`, `ExecReload=... daemon handover --home <dir>`) |
| macOS | LaunchAgent `ai.hexu.service` | `$HEXU_PREFIX/opt/hexu/current/hexu-server` |
| Windows | Scheduled Task `hexu` | `hexu.exe start` |

The LaunchAgent sets `HOME` and a `PATH` containing `~/.local/bin` and Homebrew because launchd provides neither directory. Like the systemd unit, it restarts the daemon after a failure, but not after `hexu stop`. `hexu migrate --fix` updates units and agents from earlier versions that reference `bin/hexud`.

In 1.0 the Paseo backend still handles wire protocol, authentication, and pairing. The server's `Backend` trait gives the CLI and installer a stable service entry point as more backends are added. See [`hexu-server` architecture](https://github.com/hexuai/hexu-server/blob/main/docs/architecture.md) for launcher, forwarding, warm-handover FSM, and WASM host details.

## Crash records

A panic of the CLI writes one JSON record per distinct crash to `~/.hexu/ui/crashes` (`$HEXU_HOME/ui/crashes`), with mode `0600`. `hexu-ui` shows it as a crash of the `hexu-cli` component. The record contains the version, release tag, command name without arguments, source location, and internal CLI function frames. Panic messages are mapped to a fixed set so no user argument or file path enters the record.

## Compile-time assets

- `src/commands.json` is deflate-compressed by `build.rs` into `OUT_DIR/commands.json.deflate` for `hexu schema` and help output.
- `VERSION` defines the base CLI version; `HEXU_RELEASE_TAG` overrides it for tagged release builds (`hexu-vX.Y.Z[-N]`).
- `skills/` holds first-class Hexu skills embedded by `build.rs`. `ui-skills/` holds UI skill snapshots referenced by `src/skills/catalog.rs`. A sibling `../hexu-paseo/skills` checkout or `HEXU_PASEO_DIR` adds compatibility skills.

## Install and home layout

- Binaries install under `$HEXU_PREFIX/bin` (default `~/.local/bin`) with versioned service directories under `$HEXU_PREFIX/opt/hexu/`. `bin/hexu-server` runs the active release. An existing `bin/hexud` link, its former name, keeps working, but new installations create none.
- State lives under `~/.hexu` (`HEXU_HOME`): `config.json` holds CLI settings, `ui/` belongs to `hexu-ui`, and `server/<backend>` is the home of a daemon backend.
- `~/.hexu/server/paseo` and `~/.paseo` are one folder, so `hexu-server` and upstream Paseo can take turns on the same database, keys, settings, and plugins (`src/install_shared/paseo_home.rs`). Whichever exists first is the folder, and the other links to it. `hexu` passes, stores, and displays `~/.hexu/server/paseo`.
- Home precedence: `--home`, `$HEXU_HOME/server/paseo`, `PASEO_HOME`, `~/.hexu/server/paseo`. With both variables set, `$HEXU_HOME/server/paseo` shares the folder that `PASEO_HOME` names.
- `~/.hexu/paseo`, the link of hexu 1.1.10 and older, still selects the folder when `~/.hexu/server/paseo` is created.
- Updates verify SHA-256 checksums before atomic replacement and record known-good versions so failed starts roll back cleanly.
- Windows neither overwrites nor deletes a running program. `replace` in `src/files.rs` renames it to a hidden backup name (such as `.hexu-ui.exe.0.old`) and renames the new executable over the target path. The next update or next start of an installed `hexu-ui` removes unused old binaries.
- Each release of the service and UI has its own versioned directory. On Windows an update also retargets Start Menu, taskbar, and desktop shortcuts of `hexu-ui` (`src/retarget-shortcuts.ps1`).

## Release verification

Every release artifact ships alongside a `.sha256` file and a consolidated `SHA256SUMS` manifest. Linux x64 builds target static `x86_64-unknown-linux-musl` using `SYS_renameat2` for atomic directory swaps.
