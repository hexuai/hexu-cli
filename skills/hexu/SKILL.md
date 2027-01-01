---
name: hexu
description: Hexu reference for managing the native daemon, hosts, projects, workspaces, workspace scripts, agents, terminals, plugins, local skills, schedules, and heartbeats with Paseo compatibility.
---

Hexu is a native daemon (`hexu-server`), desktop client (`hexu-ui`), and launcher CLI (`hexu`), wire- and home-compatible with Paseo. Control hosts through MCP tools, `hexu`, or `paseo`.

## Connected hosts

`list_hosts` returns the calling daemon (`self`) and registered destinations (`hosts`). Pass a destination's `serverId` to tools; labels are display names.

These accept `serverId` (omit it for the calling daemon): `create_workspace`, `list_workspaces`, `inspect_workspace`, `update_workspace`, `create_agent`, `send_agent_prompt`, `subscribe_agent`, `unsubscribe_agent`, `get_agent_status`, `get_agent_activity`, `list_agents`. Other MCP tools act on the calling daemon.

Keep `{ serverId, agentId }` together, e.g. `send_agent_prompt`:

```json
{ "serverId": "srv_build", "agentId": "agent_123", "prompt": "Continue" }
```

Remote paths and workspace IDs belong to the destination.

```bash
hexu ssh --list
hexu ssh <ssh-host-alias>
paseo --host localhost:6768 host add localhost:6779 --label build
paseo --host localhost:6768 host ls --json
```

## Projects

```bash
paseo project create [path]
paseo project ls
paseo project rename <project-id> <name>
paseo project rename <project-id> --reset
paseo project delete <project-id> [--force]
```

Locally, `project create` defaults to the current directory and resolves relative paths on the CLI machine. With `--host` or `PASEO_HOST`, always give a path; the target daemon interprets it on its machine.

`project delete` archives active workspaces, disposes daemon-managed worktrees, and unregisters the project; the project directory stays. If any workspace warns (e.g. uncommitted changes, running agent, plugin guard), it changes nothing and exits `1` with `PROJECT_REMOVE_BLOCKED`. Report the warnings; pass `--force` only if the user agreed or the work is known to be disposable.

## Workspaces

**`create_workspace`**: needs no agent. Required: `isolation`:

- `local`: `path` is a local directory.
- `worktree`: `mode: "branch-off"` (`branchName`, `baseBranch`), `"checkout-branch"` (`branch`), or `"checkout-pr"` (`prNumber`, optional `forge`). `path` is the source checkout; without it, the source may resolve from `projectId`. `worktreeSlug` sets the managed path.
- `managed`: standalone directory without a project; omit `path` and `projectId`.

`projectId` is the owning project; `metadata` is initial JSON metadata. Returns the workspace descriptor (`workspaceId`, `metadata`, ...). `background` hides the workspace from the UI and defaults to your visibility; omit it unless the user asks.

Choose `baseBranch` explicitly: `origin/main` is the remote-tracking branch, `refs/heads/main` local main; bare `main` prefers local, else `origin/main`. Workspace comparisons keep the resolved ref, even after a rebase or PR target change.

**`list_workspaces`**: compact rows of active workspaces without `metadata` (`limit` default `20`, max `100`; returns `totalCount`, `hasMore`). Filters: `query`, `projectId`, `cwd` (expands `~`), `includeBackground: true`.

**`inspect_workspace`**: `{ workspaceId?, serverId? }`. Full detail of one active workspace: `metadata`, branches, labels, status, timestamps.

**`update_workspace`**: `{ workspaceId?, title?, metadata? }`. `title: null` restores the derived name. `metadata` is a top-level JSON patch: keys replace values, `null` removes a key. Common keys: `issues` (array of URLs or refs), `body`, `summary`, `notes`; custom keys allowed.

For `inspect_workspace` and `update_workspace`, omitted `workspaceId` means your current workspace on the calling daemon; pass it with a remote `serverId`.

**`archive_workspace`**: `{ workspaceId, force? }`. Archives the workspace, its agents, and its terminals. Local directories stay; an owned worktree is removed only when its last active workspace reference is archived. If archiving would delete or interrupt something (e.g. uncommitted changes, another running agent), it fails with warnings and changes nothing. Report them; pass `force: true` only if the user agreed or the work is known to be disposable.

**`rename_workspace`**: `{ workspaceId?, title }`. Legacy; prefer `update_workspace` when also changing metadata.

## Workspace scripts

Scripts in `paseo.json` share one supervised lifecycle across tools and CLI.

- **`list_workspace_scripts`**: `{ workspaceId }`. Lifecycle, service port, proxy URLs, health, exit code, terminal ID.
- **`start_workspace_script`**, **`stop_workspace_script`**: `{ workspaceId, scriptName }`. Return status metadata.

The CLI takes a workspace ID or resolves the current directory:

```bash
paseo script ls [--cwd <path> | --workspace <workspace-id>]
paseo script start <name> [--cwd <path> | --workspace <workspace-id>]
paseo script stop <name> [--cwd <path> | --workspace <workspace-id>]
```

## Agents

**`create_agent`**: required `title`, `provider` (`<provider>/<model>`), `initialPrompt`; optional `workspaceId`, `detached`, `subscribe`, `settings`, `labels`. Returns `{ agentId, workspaceId, detached, subscribed, guidance, ... }`.

- **Model:** must be available in the target workspace. `list_profiles` reads the calling daemon. `list_models` uses the calling agent's working directory, even if you pass another `workspaceId` to `create_agent`; for workspace-specific models, call it from an agent there.
- **Remote models:** `paseo --host <endpoint> provider models <provider>` lists the destination's global catalog, which can omit workspace models or include ones unavailable there. It needs direct CLI access to the endpoint; a registered `serverId` is not enough.
- **`settings`:** `modeId`, `thinkingOptionId`, provider-specific `features`; preferably from an Agent profile. Codex fast mode: `settings: { features: { "fast_mode": true } }`.
- **Parentage:** agent-scoped creation makes your subagent (`detached: false`). `detached: true` makes an independent agent: no parent link, UI nesting, or archive cascade. Placement never changes parentage: a cross-workspace child stays your subagent though it also shows as a normal tab there.
- **Placement:** on your host, omitted `workspaceId` means your current workspace. On another host, list or create a workspace with its `serverId`, then pass that `workspaceId` and `serverId`.
- **Detaching** an existing subagent is an explicit user action in the subagents track, not an agent tool; it also clears parent-bound subscriptions.
- **`subscribe`:** defaults to `true` if attached, `false` if `detached: true`. Subscriptions survive turns and restarts.

**`subscribe_agent`**: `{ agentId, serverId? }`. Durable updates when an agent settles (idle with no active work or PR watches), errors, needs input, or closes while active.

**`unsubscribe_agent`**: `{ agentId, serverId? }`. Idempotent.

**`list_agent_subscriptions`**: `{}`. Your active durable subscriptions.

**`update_agent`**: `{ agentId, name?, labels?, settings? }`. `settings` changes runtime: `modeId`, `model`, `thinkingOptionId`, provider-specific `features`.

**`list_agents`**: compact rows across the whole host unless `cwd` or `workspaceId` is set (`limit` default `20`, max `100`; returns `totalCount`, `hasMore`). Filters: `query`, `workspaceId`, `cwd` (expands `~`), `statuses`, `labels`, `includeArchived`, `includeBackground`.

**`archive_agent`**: `{ agentId }`. Interrupts if running and removes from the active list.

### Agent delegation

- Create a managed child from its intended parent via agent-scoped `create_agent`; `workspaceId` can place it elsewhere. If a provider-native child cannot confirm its caller scope, have the intended parent call.
- Before delegating by CLI, verify `PASEO_AGENT_ID` is the intended parent on the target daemon. If missing or different, have the intended parent make an agent-scoped call. User-initiated top-level launches need no caller.
- Read the child on its host: `get_agent_status` -> `snapshot.labels["paseo.parent-agent-id"]`, or `paseo agent inspect <child-id> --json` -> `ParentAgentId`, must equal the intended parent ID. If you cannot verify it, report the child ID and observed state, and do not retry creation until that child is accounted for.

## Sending prompts to agents

**`send_agent_prompt`**: `{ agentId, prompt, activeTurnBehavior? }`. Returns at once. Omit `activeTurnBehavior` unless a mid-turn agent needs non-default handling:

- `steer` (default): read at the agent's next step while it keeps working. If the provider cannot steer or refuses mid-turn, the message waits for turn end.
- `queue`: wait for turn end.
- `interrupt`: stop the turn and start a new one with the message.

Read `guidance` in the response. If your message waits for turn end but cannot wait, send a short `interrupt` follow-up instead of resending (agent follow-ups carry earlier agent-queued messages ahead of them).

An unread steer is lost, with the messages it carried, if its turn stops or is interrupted. If a message must arrive, use `queue` or `interrupt`.

## Agent profiles and provider discovery

**`list_profiles`**: launch bundles configured by the human. Before choosing how to launch a delegated agent, call it and read every profile's `notes`. With usage reporting on, profiles reference the top-level `usage` map via `usageReportIds`; weigh quota, balances, reset times, and staleness. Use the profile the user named, else the best `notes` match.

`create_agent` has no `profile` parameter. Materialize the profile, omitting absent values:

- `provider` + `model` -> `provider` as `provider/model`
- `modeId` -> `settings.modeId`
- `thinkingOptionId` -> `settings.thinkingOptionId`
- `systemPrompt` -> `settings.systemPrompt`
- `options` -> `settings.features`

A profile is only launch configuration: do not remember it or infer drift later.

If no profile fits or none exist, use these instead of guessing, and tell the user when no configured profile fit:

- **`list_providers`**: compact availability and modes.
- **`list_models`**: one provider's full list. Can be large; use only for model IDs or thinking options.
- **`inspect_provider`**: compact capabilities and features. Required `provider`; `cwd` outside agent-scoped sessions; optional `settings` with draft `model`, `modeId`, `thinkingOptionId`, `features`. Set only feature IDs it returns (Codex fast mode: `fast_mode`) in `create_agent` or `update_agent`.

## Terminals and live events

`hexu term` scripts daemon-managed terminals; `hexu events` streams events read-only:

```bash
hexu term list --json
hexu term run --label build -- cargo test --locked
hexu term wait build
hexu term capture build
hexu term send build "status" Enter
hexu term kill build
hexu events --json
```

In agent sessions: `create_terminal`, `list_terminals`, `capture_terminal`, `send_terminal_keys`, `kill_terminal`.

## Local skills and plugins

Bundled, local, and Git skills, offline:

```bash
hexu skills list --json
hexu skills install hexu
hexu skills install --all
hexu skills update --check
hexu skills update
hexu skills remove <name>
```

Installed file hashes live in `.hexu-managed-files.json`; `.paseo-managed-files.json` installs, including legacy `paseo` and `paseo-*` skills, still work.

Daemon plugins (to build them or check `pluginsEnabled`, see **hexu-plugin**):

```bash
hexu plugin list --json
hexu plugin discover <source>
hexu plugin add <source>
hexu plugins sync
```

## Schedules and heartbeats

**`create_schedule`**: new agent per cron run, for recurring work in fresh agents. Required `prompt`, `cron`, `provider`; optional `timezone`, `name`, `cwd`, `archiveOnFinish`, `maxRuns`, `expiresIn`. Runs archive their workspace at the end; pass `archiveOnFinish: false` if someone reads or answers the run afterward.

**`create_heartbeat`**: cron prompt to you, for reminders, PR/build babysitting, and status checks that belong in this conversation. Required `prompt`, `cron`; optional `timezone`, `name`, `maxRuns`, `expiresIn`.

**`delete_heartbeat`**: stops one. To change task or cadence, delete and recreate.

## Waiting

Attached subagents start with a durable subscription, including across hosts. `send_agent_prompt` never changes subscriptions and returns `subscribed: true | false`; use `subscribe_agent` or `unsubscribe_agent` to change that. Finish your turn and wait for notifications; never poll.

## CLI semantics and Paseo compatibility

Hexu's home `~/.hexu/server/paseo` and `~/.paseo` are one folder. Hexu keeps Paseo CLI semantics:

```bash
hexu status --json
hexu doctor --json
hexu schema
paseo workspace create --isolation worktree --mode branch-off --new-branch fix-x --base origin/main
paseo workspace create --isolation worktree --mode checkout-branch --branch existing-work
paseo workspace create --isolation worktree --mode checkout-pr --pr-number 42
paseo run --provider <provider>/<model> --workspace <workspace-id> "<prompt>"
paseo send <agent-id> "<follow-up>"
paseo send <agent-id> --behavior steer "<follow-up that cannot wait>"
paseo ls
paseo schedule create --cron "*/15 * * * *" "ping main build"
paseo heartbeat create --cron "*/15 * * * *" "check the build"
```

Discover commands with `hexu --help`, `hexu schema`, `paseo --help`, `paseo <cmd> --help`.

Setup, daemon status, updates, logs, migration, troubleshooting: **hexu-help**.
