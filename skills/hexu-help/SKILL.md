---
name: hexu-help
description: Answer questions about Hexu and Paseo compatibility, including setup, configuration, connectivity, providers, workspaces, updates, migration, logs, and troubleshooting. Use when a user asks how Hexu works, how to configure it, or why something is broken; use the hexu skill instead to operate agents and workspaces through MCP or the CLI.
---

# Hexu Help

You are helping a user understand, configure, or troubleshoot Hexu (`hexu`, `hexud`, and `hexu-ui`) as well as Paseo compatibility. Answer their question directly, verify claims against local checkout docs or live command output when available, and include relevant references.

Use the user's question and current conversation as input, including any arguments supplied with the skill invocation.

## Check local documentation first

When working inside a Hexu repository checkout, read the owning guide before answering:

- `docs/guides/daemon.md`: `hexu` CLI, `hexud`, shared `~/.paseo` home, migration, updates, limits, SSH, and local skills
- `docs/guides/hexu-ui.md`: `hexu-ui` desktop client, connection, skills, Manager, and settings
- `docs/reference/backends.md`: daemon/UI compatibility and wire contracts

For upstream Paseo behavior or when outside a checkout, check `hexu schema` and `hexu --help` (and [https://paseo.sh/llms.txt](https://paseo.sh/llms.txt) for upstream Paseo protocol/docs).

## Establish the topology first

Identify the daemon and client involved before diagnosing versions, paths, providers, logs, updates, or connectivity. `hexu-ui` can connect to a local `hexud`, a Standard Paseo daemon, or remote hosts at the same time.

Establish two facts:

1. **Where and how the daemon runs**
   - **Hexu native daemon (`hexud`):** installed and managed via `hexu` under `~/.local/opt/hexu/` (or `HEXU_PREFIX`), sharing `~/.paseo` through `~/.hexu/paseo`.
   - **Standard Paseo / Paseo Bun:** installed separately (npm/bun or Paseo Desktop) and running against `PASEO_HOME` (default `~/.paseo`).
   - **Remote / SSH / Docker:** the daemon, its home, provider CLIs, credentials, and workspaces live on the remote machine or container.
2. **How the affected client reaches it**
   - same-machine local connection (`ws://127.0.0.1:6767/ws`)
   - SSH tunnel (`hexu ssh`)
   - relay connection
   - direct LAN, VPN, or Tailscale connection

Record which host the user is viewing and which machine runs it. A local `hexu status` describes the local daemon; it may not be the remote host visible in `hexu-ui`.

## Diagnose before changing state

Compare the client and daemon versions first, and run the smallest relevant read-only checks:

```bash
hexu --version
hexu status --json
hexu doctor --json
hexu releases --json
hexu config list --json
paseo provider diagnostic <provider> --json
```

Use the status-reported home, listen address, and log path for further checks. Probe `http://127.0.0.1:6767/api/health` or read daemon logs only when those values match the affected daemon.

**Never stop, restart, or reload a running daemon, edit config, update software, or expose a network listener without the user's explicit permission.** A daemon restart can interrupt the agent performing the diagnosis.

For migration audits from Standard Paseo, run `hexu migrate --dry-run --json` first (read-only).

For a missing provider or `command not found`, run `paseo provider diagnostic <provider>` against the affected host, or open **Settings -> your host -> Providers -> provider -> Diagnostic**. Compare its resolved binary, daemon `PATH`, and provider version with a login shell. Shell aliases and functions are not executable paths.

## Logs and local files

Use these defaults on the machine where the daemon or desktop app runs. Substitute the status-reported `HEXU_HOME` and `PASEO_HOME` when customized.

- Hexu CLI config: `~/.hexu/config.json`
- Hexu UI state and settings: `~/.hexu/ui/`
- Shared daemon home link: `~/.hexu/paseo` -> `~/.paseo`
- Daemon config: `~/.paseo/config.json`
- Daemon log: `~/.paseo/daemon.log` (read with `hexu logs --lines 100`)
- Agent records and timelines: `~/.paseo/paseo.db` (SQLite, open read-only)
- Default managed worktree root: `~/.paseo/worktrees/`
- Installed Hexu releases: `~/.local/opt/hexu/` (or `$HEXU_PREFIX/opt/hexu/`)

Read the narrowest useful log slice and redact credentials, pairing offers, tokens, passwords, and user codes before sharing.

## Skills and updates

- Check local skill state: `hexu skills list --json` and `hexu skills update --check`.
- Hexu writes `.hexu-managed-files.json` and also recognizes legacy `.paseo-managed-files.json` installs (`paseo`, `paseo-*`, `paseo-tidy`).
- Check component updates without installing: `hexu update --check --json`.
- Roll back a daemon release: `hexu releases` then `hexu rollback` (with user permission before restarting).

## Escalate with evidence

If diagnostics do not resolve the problem, collect the `hexu --version`, `hexud --version`, `hexu-ui` version, OS, install method, connection method, exact error, minimal reproduction, and a small redacted log excerpt.

- Hexu issues: [maci0/hexu Issues](https://github.com/maci0/hexu/issues)
- Upstream Paseo issues: [getpaseo/paseo Issues](https://github.com/getpaseo/paseo/issues)
