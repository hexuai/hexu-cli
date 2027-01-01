# Development

## Prerequisites

- Rust 1.89+ (CI pins `1.101.0`)
- `gust` for distributed/cached Rust compilation (optional; plain `cargo` works identically)
- Node.js 24+ and Python 3 for integration checks (`scripts/install.test.ts`, `scripts/hexu-check.py`)

## Build and test

Run the full locked unit and CLI test suites:

```sh
HOME=/home/maci gust cargo test --locked -j 64
HOME=/home/maci gust cargo test --manifest-path installer/Cargo.toml --locked -j 64
```

Build and run the CLI integration suite:

```sh
HOME=/home/maci gust cargo build --locked --bin hexu -j 64
python3 scripts/hexu-check.py target/debug/hexu
node --test scripts/install.test.ts
```

## Cross-compilation

| Target | Command |
| --- | --- |
| Linux x64 static musl | `cargo build --release --locked --target x86_64-unknown-linux-musl --bin hexu` |
| Windows x64 CLI + installer | `cargo xwin build --release --locked --target x86_64-pc-windows-msvc` and `--manifest-path installer/Cargo.toml` |
| macOS arm64 / x64 (on Linux) | `bash scripts/macos-cross-build.sh hexu aarch64-apple-darwin` |

## Releases

1. Bump `VERSION` (semver `X.Y.Z`).
2. Tag `hexu-vX.Y.Z` (or `hexu-vX.Y.Z-N` for re-cuts) and push.
3. `.github/workflows/release.yml` builds Linux x64, Windows x64 (`hexu-windows-x64.exe` + `hexu-installer-windows-x64.exe`), and optional macOS binaries, verifies `SHA256SUMS`, and publishes the GitHub release.
