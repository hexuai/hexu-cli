---
name: hexu-help
description: Answer questions about Hexu and Paseo compatibility, including setup, configuration, connectivity, providers, workspaces, updates, migration, logs, and troubleshooting. Use when a user asks how Hexu works, how to configure it, or why something is broken. To operate agents and workspaces through MCP or the CLI, use the hexu skill.
---

Answer directly, verify claims against checkout docs or live command output when available, and cite references. Input: user question, conversation, and skill arguments.

## Docs first

In a Hexu checkout, read the owning guide before answering:

- `docs/guides/daemon.md`: `hexu` CLI, `hexud`, shared `~/.paseo` home, migration, updates, limits, SSH, local skills
- `docs/guides/hexu-ui.md`: `hexu-ui`, connection, skills, Manager, settings
- `docs/reference/backends.md`: daemon/UI compatibility, wire contracts

Elsewhere, or for upstream Paseo: `hexu schema`, `hexu --help`, and <https://paseo.sh/llms.txt> (upstream protocol/docs).

## Then topology

Identify daemon and client before diagnosing versions, paths, providers, logs, updates, or connectivity. `hexu-ui` can connect to local `hexud`, Standard Paseo, and remote hosts at once.

1. **Where the daemon runs**
   - **`hexud`:** managed by `hexu` under `~/.local/opt/hexu/` (or `HEXU_PREFIX`), sharing `~/.paseo` through `~/.hexu/paseo`.
   - **Standard Paseo / Paseo Bun:** installed separately (npm/bun or Paseo Desktop), running against `PASEO_HOME` (default `~/.paseo`).
   - **Remote / SSH / Docker:** daemon, home, provider CLIs, credentials, and workspaces live on that machine or container.
2. **How the client reaches it:** local (`ws://127.0.0.1:6767/ws`), SSH tunnel (`hexu ssh`), relay, or direct LAN, VPN, or Tailscale.

Record which host the user is viewing and its machine. Local `hexu status` describes the local daemon, maybe not the host visible in `hexu-ui`.

## Diagnose before changing state

Compare client and daemon versions first, then run the smallest relevant read-only checks:

```bash
hexu --version
hexu status --json
hexu doctor --json
hexu releases --json
hexu config list --json
paseo provider diagnostic <provider> --json
```

Use the status-reported home, listen address, and log path. Probe `http://127.0.0.1:6767/api/health` or read daemon logs only when they match the affected daemon.

**Never stop, restart, or reload a running daemon, edit config, update software, or expose a network listener without the user's explicit permission.** A restart can interrupt you.

Standard Paseo migration audits: run `hexu migrate --dry-run --json` first (read-only).

Missing provider or `command not found`: run `paseo provider diagnostic <provider>` against the affected host, or open **Settings -> your host -> Providers -> provider -> Diagnostic**. Compare its resolved binary, daemon `PATH`, and provider version with a login shell. Shell aliases and functions are not executable paths.

## Logs and local files

Defaults on the machine running the daemon or app (substitute status-reported `HEXU_HOME` and `PASEO_HOME`):

- Hexu CLI config: `~/.hexu/config.json`
- Hexu UI state and settings: `~/.hexu/ui/`
- Shared daemon home link: `~/.hexu/paseo` -> `~/.paseo`
- Daemon config: `~/.paseo/config.json`
- Daemon log: `~/.paseo/daemon.log` (`hexu logs --lines 100`)
- Agent records and timelines: `~/.paseo/paseo.db` (SQLite, open read-only)
- Managed worktrees: `~/.paseo/worktrees/`
- Hexu releases: `~/.local/opt/hexu/` (or `$HEXU_PREFIX/opt/hexu/`)

Read the narrowest useful log slice. Before sharing, redact credentials, pairing offers, tokens, passwords, and user codes.

## Skills and updates

- Skill state: `hexu skills list --json`, `hexu skills update --check`.
- Hexu writes `.hexu-managed-files.json` and recognizes legacy `.paseo-managed-files.json` installs (`paseo`, `paseo-*`, `paseo-tidy`).
- Update check without installing: `hexu update --check --json`.
- Daemon rollback: `hexu releases`, then `hexu rollback` (get permission before restarting).

## Escalate

If unresolved, collect `hexu --version`, `hexud --version`, `hexu-ui` version, OS, install and connection methods, exact error, minimal reproduction, and a small redacted log excerpt.

- Hexu: <https://github.com/hexuai/hexu/issues>
- Upstream Paseo: <https://github.com/getpaseo/paseo/issues>
