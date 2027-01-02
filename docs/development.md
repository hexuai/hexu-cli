# Development

## Prerequisites

- Rust 1.89+ (CI pins `1.101.0`)
- `gust` for distributed/cached Rust compilation (optional; plain `cargo` works identically)
- Node.js 24+ and Python 3 for integration checks (`scripts/install.test.ts`, `scripts/hexu-check.py`)

## Build and test

Run the full locked unit, CLI, and documentation checks:

```sh
gust cargo test --locked -j 64
python3 scripts/check-docs.py
```

Follow the canonical [Hexu documentation standard](https://github.com/hexuai/hexu/blob/main/docs/documentation-standard.md) when editing Markdown files.

Build and run the CLI integration suite:

```sh
gust cargo build --locked --bin hexu -j 64
python3 scripts/hexu-check.py target/debug/hexu
HEXU_BINARY="$PWD/target/debug/hexu" node --test scripts/install.test.ts
```

CI runs `tests/windows_update.rs` on a Windows runner. Its tests replace running programs, hand a daemon over, and register URLs for the account, so set `HEXU_TEST_WINDOWS_SYSTEM=1` only on a throwaway machine:

```sh
cargo test --locked --bin hexu --test windows_update
```

## Cross-compilation

| Target | Command |
| --- | --- |
| Linux x64 static musl | `cargo build --release --locked --target x86_64-unknown-linux-musl --bin hexu` |
| Windows x64 CLI | `cargo xwin build --release --locked --target x86_64-pc-windows-msvc --bin hexu` |
| macOS arm64 / x64 (on Linux) | `bash scripts/macos-cross-build.sh hexu aarch64-apple-darwin` |

See [build ownership](architecture.md#build-ownership) for the Windows installer.

## Releases

1. Bump `VERSION` (semver `X.Y.Z`).
2. Tag `hexu-vX.Y.Z` (or `hexu-vX.Y.Z-N` for re-cuts) and push.
3. `.github/workflows/release.yml` builds Linux x64, Windows x64 (`hexu-windows-x64.exe`), and optional macOS binaries, verifies `SHA256SUMS`, and publishes the GitHub release. Follow the [Hexu release notes standard](https://github.com/hexuai/hexu/blob/main/docs/release-notes-standard.md) for release notes.
