# Architecture

`hexu-cli` owns the user-facing command line, self-installer, update lifecycle, skill distribution, and SSH host bootstrapping for hexu.

## Crate split

The repository keeps two independent Rust crates so the portable CLI stays minimal and free of desktop or Win32 GUI dependencies:

| Crate | Manifest | Output |
| --- | --- | --- |
| `hexu` | `Cargo.toml` | `hexu-linux-x64`, `hexu-windows-x64.exe`, `hexu-darwin-{arm64,x64}` |
| `hexu-installer` | `installer/Cargo.toml` | `hexu-installer-windows-x64.exe` |

## Compile-time assets

- `src/commands.json` is deflate-compressed by `build.rs` into `OUT_DIR/commands.json.deflate` for `hexu schema` and help output.
- `VERSION` defines the base CLI version; `HEXU_RELEASE_TAG` overrides it for tagged release builds (`hexu-vX.Y.Z[-N]`).
- `skills/` holds first-class hexu skills embedded by `build.rs`; `ui-skills/` holds UI skill snapshots referenced by `src/skills/catalog.rs`. If a sibling `../hexu-paseo/skills` checkout (or `HEXU_PASEO_DIR`) is present, compatibility skills are embedded as well.

## Install and home layout

- Binaries install under `$HEXU_PREFIX/bin` (default `~/.local/bin`) with versioned service directories under `$HEXU_PREFIX/opt/hexu/`.
- State lives under `~/.hexu/<backend>`. For the Paseo backend, `~/.hexu/paseo` links to `~/.paseo` so existing sessions and workspaces remain shared (`src/install_shared/paseo_home.rs`).
- Updates verify SHA-256 checksums before atomic replacement and record known-good versions so failed starts roll back cleanly.

## Release verification

Every release artifact ships alongside a `.sha256` file and a consolidated `SHA256SUMS` manifest. Linux x64 builds target static `x86_64-unknown-linux-musl` using `SYS_renameat2` for atomic directory swaps.
