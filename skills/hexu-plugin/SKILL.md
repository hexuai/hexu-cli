---
name: hexu-plugin
description: Build and manage trusted Hexu and Paseo-compatible plugins. Use when the user asks to create, edit, install, reload, enable, disable, remove, publish, or troubleshoot a plugin, or to add client/server contributions such as screens, panels, sidebar items, composer controls, settings screens, hooks, agent tools, MCP servers, providers, or plugin RPCs.
---

# Hexu Plugins

Build or manage the plugin that the user asked for. Do the work yourself. Do not send the user to the docs in place of doing the work.

Use the user's request and current conversation as input, including any arguments supplied with the skill invocation.

Hexu runs Paseo-compatible plugins on `hexud` (`index.server.ts`) and compiles plugin client UIs (`index.client.tsx` or `index.hexu.tsx`) for `hexu-ui`. For `hexu-ui`-specific widget support, Porffor compilation, and text previews, also read the **hexu-ui-plugin** skill.

## Read the current contract

Before writing a contribution, read the owning contract:

- In a Hexu checkout, read `docs/reference/plugin-interface.md` and `docs/reference/plugin-summaries.md` (and `paseo/public-docs/plugins/` if the Paseo docs are present).
- Elsewhere, fetch [https://paseo.sh/llms.txt](https://paseo.sh/llms.txt) and read the plugin reference pages for upstream Paseo SDK details.
- If offline, continue from this skill and **hexu-ui-plugin**.

## Choose the contributions

A plugin usually combines client registrations (`index.client.tsx`) and server registrations (`index.server.ts`). Build only on supported SDK registrations; do not import daemon internals or `@getpaseo/plugin/client/host`.

### Client contributions (`index.client.tsx`)

Register these on `client` (each returns a cleanup function; `addHeaderButton` and `addComposerPill` return `{ update, remove }`):

- `addScreen`: full plugin page opened via `openScreen({ screenId, params })`.
- `addWorkspacePanel`, `addAgentPanel`, `addFilePanel`: tabs beside agents, terminals, and files.
- `addSidebarHeaderItem`, `addSidebarFooterItem`, `addSidebarView`: sidebar entries or replacement sidebar views.
- `addWorkspaceRowBadgeItem`: badges beneath workspace titles.
- `addCommandCenterItem`, `addAction`, `addKeybinding`: Command Center entries, named actions, and shortcuts.
- `addSlashCommand`: `/name args` composer commands handled by plugin code.
- `addMarkdownMatcher`, `addCodeBlockRenderer`: custom Markdown patterns and fenced block renderers.
- `addHeaderButton`, `addComposerPillItem`, `addComposerPill`, `addComposerItem`, `addNewWorkspaceItem`, `addAttachmentSource`, `addChatFooterItem`: workspace header and composer UI extensions.
- `addSettingsScreen`: plugin settings tab under **Settings -> Plugins**.
- `addTheme`: light or dark theme under **Settings -> Appearance**.
- `addTimelineTransformer`, `addTimelineRenderer`: customize or render plugin-owned timeline items.

Import shared contracts (`defineRpc`, `defineSubscription`, `defineSettings`) from `@getpaseo/plugin`, client hooks (`usePaseo`, `useRpc`, `useSubscription`, `useSettings`, `useWorkspace`, `useAgent`, `useComposer`) from `@getpaseo/plugin/client`, and host UI components from `@getpaseo/plugin/client/ui`.

Check **hexu-ui-plugin** before relying on APIs that `hexu-ui` stubs or omits, and feature-guard optional client registrations when targeting both `hexu-ui` and upstream Paseo clients.

### Server contributions (`index.server.ts`)

Register these on `server`:

- `handle(contract, handler)`: plugin RPCs (`defineRpc`) and event streams (`defineSubscription`).
- `addHook(name, handler)`: observe or modify workspace, worktree, agent, permission, message, and access operations. Do not use deprecated `server.on` or `server.before`.
- `registerSettings`: persist plugin settings declared with `defineSettings`.
- `registerProvider`: register a coding agent provider (use `runAcpProvider` from `@getpaseo/plugin/server/acp` for ACP agents).
- `registerUsageSource`: provide quota and usage reports.
- `registerWorktreeManager`: integrate external worktree managers.

Set `permissions` explicitly on every `defineRpc` and `defineSubscription` (for example `["workspace.read"]` or `["workspace.write"]`); omitting `permissions` defaults to `["daemon.manage"]`. Inside RPC and subscription handlers, prefer `context.paseo` so calls run with the caller's permissions; reserve `server.paseo` for background timers or privileged tasks.

## Create the project

Use an absolute path on the daemon machine:

```bash
paseo plugin init /absolute/path/to/my-plugin
# Or --server-only for a daemon-only plugin without client UI.
cd /absolute/path/to/my-plugin
bun install
```

Standard layout:

- `paseo-plugin.json`: manifest with `id`, `requirements`, optional `managerActions`, and `build` commands.
- `index.client.tsx` + `client/`: client bundle (cannot import `server/` or `node:` modules).
- `index.server.ts` + `server/`: daemon subprocess bundle (cannot import `client/`, React, or React Native).
- `shared/`: Zod contracts and plain values shared by both runtimes.

Each entry default-exports one `contribute` function and returns a cleanup callback (sync or async) that releases timers, watchers, sockets, and subscriptions.

## Write cross-platform client UI

- Use React Native primitives (`View`, `Text`, `Pressable`, `ScrollView`, `TextInput`). Never use HTML elements, `className`, CSS strings, `onClick`, or DOM globals outside `client/web.ts` gated on `Platform.OS === "web"`.
- Read colors from `theme.colors` (`foreground`, `foregroundMuted`, `surface0`, `surface1`, `accent`, `border`) and typography from `theme.fontSize` with numeric fallbacks (`theme.fontSize?.base ?? 14`).
- Use `layout.compact` for narrow windows and phones.
- Read cached state with `useWorkspace(id, selector)` and `useAgent(id, selector)` and use `usePaseo()` for daemon operations; reserve plugin RPCs for external APIs, credentials, local files, and shell commands.
- Keep credentials and secrets on the server side and never log them.

## Hosts, trust, and `pluginsEnabled`

Plugins are trusted, unsandboxed code. Server code accesses files, processes, credentials, and network on the daemon machine; client code runs inside the app. Never install a plugin that the user has not authorized or source code you have not reviewed.

Before installing or enabling a plugin on a daemon:

1. Find the daemon home (`hexu status --json` or `paseo daemon status --json`) and read `<home>/config.json`.
2. Check the root `pluginsEnabled` field (missing means `false`).
3. If `pluginsEnabled` is not `true`, stop and ask the user for explicit permission, explaining that plugins run unsandboxed on the daemon and inside the app.
4. Only after the user agrees, set `pluginsEnabled: true` in `<home>/config.json` and run `paseo reload --json` (do not restart the daemon unless the user explicitly approves).

## Install, manage, and debug

Use `hexu plugin` for local Hexu plugin management and `paseo plugin` for live daemon reload/logs:

```bash
# Hexu CLI plugin management
hexu plugin discover /absolute/path/to/plugin
hexu plugin add /absolute/path/to/plugin
hexu plugin list --json
hexu plugin update <id>
hexu plugin remove <id>
hexu plugins sync

# Live daemon plugin control (works with hexud and Paseo)
paseo plugin install /absolute/path/to/plugin
paseo plugin ls
paseo plugin reload <id>
paseo plugin logs <id>
paseo plugin enable <id>
paseo plugin disable <id>
paseo plugin remove <id>
```

Develop a plugin in a folder you own and install it by path; do not edit inside managed `plugins/` storage for Git, npm, or registry installs.

## Verify the outcome

1. Run typecheck (`bun run typecheck` or `npm run typecheck`).
2. Preview the client UI with `hexu-ui-plugin`'s `scripts/preview.ts` when targeting `hexu-ui`.
3. Install or reload the runtime ID (`paseo plugin reload <id>`) and confirm `running` in `paseo plugin ls`.
4. Check `paseo plugin logs <id>` for initialization or runtime errors.
5. Exercise the screen, command, slash command, RPC, or hook in both wide and compact layouts and dark/light themes.
