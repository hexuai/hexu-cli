---
name: hexu-plugin
description: Build and manage trusted Hexu and Paseo-compatible plugins. Use when the user asks to create, edit, install, reload, enable, disable, remove, publish, or troubleshoot a plugin, or to add client/server contributions such as screens, panels, sidebar items, composer controls, settings screens, hooks, agent tools, MCP servers, providers, or plugin RPCs.
---

Do the work yourself instead of sending the user to docs. Input: user request, conversation, and skill arguments.

`hexu-server` runs `index.server.ts`; `hexu-ui` compiles client UIs (`index.client.tsx` or `index.hexu.tsx`). For `hexu-ui` widget support, Porffor compilation, and text previews, also read **hexu-ui-plugin**.

## Read the contract first

- Hexu checkout: `docs/reference/plugin-interface.md` and `docs/reference/plugin-summaries.md` (and `paseo/public-docs/plugins/` if present).
- Elsewhere: fetch <https://paseo.sh/llms.txt> and read its plugin reference pages.
- Offline: use this skill and **hexu-ui-plugin**.

Use only supported SDK registrations; never import daemon internals or `@getpaseo/plugin/client/host`.

## Client contributions (`index.client.tsx`)

Register on `client`. Each returns a cleanup function; `addHeaderButton` and `addComposerPill` return `{ update, remove }`.

- `addScreen`: full page, opened via `openScreen({ screenId, params })`
- `addWorkspacePanel`, `addAgentPanel`, `addFilePanel`: tabs beside agents, terminals, files
- `addSidebarHeaderItem`, `addSidebarFooterItem`, `addSidebarView`: sidebar entries or replacement views
- `addWorkspaceRowBadgeItem`: badges beneath workspace titles
- `addCommandCenterItem`, `addAction`, `addKeybinding`: Command Center entries, named actions, shortcuts
- `addSlashCommand`: `/name args` composer commands handled by plugin code
- `addMarkdownMatcher`, `addCodeBlockRenderer`: Markdown patterns, fenced block renderers
- `addHeaderButton`, `addComposerPillItem`, `addComposerPill`, `addComposerItem`, `addNewWorkspaceItem`, `addAttachmentSource`, `addChatFooterItem`: workspace header and composer UI
- `addSettingsScreen`: tab under **Settings -> Plugins**
- `addTheme`: light or dark theme under **Settings -> Appearance**
- `addTimelineTransformer`, `addTimelineRenderer`: customize or render plugin-owned timeline items

Imports:

- `@getpaseo/plugin`: `defineRpc`, `defineSubscription`, `defineSettings`
- `@getpaseo/plugin/client`: `usePaseo`, `useRpc`, `useSubscription`, `useSettings`, `useWorkspace`, `useAgent`, `useComposer`
- `@getpaseo/plugin/client/ui`: host UI components

`hexu-ui` stubs or omits some APIs: check **hexu-ui-plugin**, and feature-guard optional registrations when also targeting upstream Paseo clients.

## Server contributions (`index.server.ts`)

Register on `server`:

- `handle(contract, handler)`: RPCs (`defineRpc`) and event streams (`defineSubscription`)
- `addHook(name, handler)`: observe or modify workspace, worktree, agent, permission, message, and access operations; never the deprecated `server.on` or `server.before`
- `registerSettings`: persist `defineSettings` settings
- `registerProvider`: coding agent provider (ACP agents: `runAcpProvider` from `@getpaseo/plugin/server/acp`)
- `registerUsageSource`: quota and usage reports
- `registerWorktreeManager`: external worktree managers

Set `permissions` on every `defineRpc` and `defineSubscription` (e.g. `["workspace.read"]`, `["workspace.write"]`); the default is `["daemon.manage"]`. In their handlers prefer `context.paseo`, which has the caller's permissions; reserve `server.paseo` for background timers or privileged tasks.

## Create

Use an absolute path on the daemon machine:

```bash
paseo plugin init /absolute/path/to/my-plugin   # --server-only: no client UI
cd /absolute/path/to/my-plugin
bun install
```

- `paseo-plugin.json`: `id`, `requirements`, optional `managerActions`, `build` commands
- `index.client.tsx` + `client/`: client bundle; cannot import `server/` or `node:`
- `index.server.ts` + `server/`: daemon subprocess bundle; cannot import `client/`, React, or React Native
- `shared/`: Zod contracts and plain values for both

Each entry default-exports one `contribute` function that returns a sync or async cleanup callback releasing timers, watchers, sockets, and subscriptions.

## Client UI

- Use React Native primitives (`View`, `Text`, `Pressable`, `ScrollView`, `TextInput`). No HTML elements, `className`, CSS strings, `onClick`, or DOM globals outside `client/web.ts` gated on `Platform.OS === "web"`.
- Colors: `theme.colors` (`foreground`, `foregroundMuted`, `surface0`, `surface1`, `accent`, `border`). Type: `theme.fontSize` with numeric fallbacks (`theme.fontSize?.base ?? 14`).
- Narrow windows and phones: `layout.compact`.
- Cached state: `useWorkspace(id, selector)`, `useAgent(id, selector)`. Daemon operations: `usePaseo()`. Plugin RPCs only for external APIs, credentials, local files, and shell commands.
- Keep secrets on the server; never log them.

## Trust and `pluginsEnabled`

Plugins are trusted and unsandboxed: server code reaches the daemon machine's files, processes, credentials, and network; client code runs inside the app. Never install a plugin the user has not authorized or source you have not reviewed.

Before installing or enabling:

1. Find the daemon home (`hexu status --json` or `paseo daemon status --json`); read `<home>/config.json`.
2. Check root `pluginsEnabled` (missing means `false`).
3. If not `true`, stop, explain that plugins run unsandboxed on the daemon and in the app, and ask for explicit permission.
4. Only once the user agrees, set it to `true` there and run `paseo reload --json`. Restart the daemon only with explicit approval.

## Manage

```bash
# Local Hexu management
hexu plugin discover /absolute/path/to/plugin
hexu plugin add /absolute/path/to/plugin
hexu plugin list --json
hexu plugin update <id>
hexu plugin remove <id>
hexu plugins sync

# Live daemon control (hexu-server and Paseo)
paseo plugin install /absolute/path/to/plugin
paseo plugin ls
paseo plugin reload <id>
paseo plugin logs <id>
paseo plugin enable <id>
paseo plugin disable <id>
paseo plugin remove <id>
```

Develop in a folder you own, installed by path. Never edit managed `plugins/` storage (Git, npm, registry installs).

## Verify

1. Typecheck: `bun run typecheck` or `npm run typecheck`.
2. For `hexu-ui`, preview with **hexu-ui-plugin**'s `scripts/preview.ts`.
3. Install or `paseo plugin reload <id>`; confirm `running` in `paseo plugin ls`.
4. Check `paseo plugin logs <id>` for errors.
5. Exercise the screen, command, slash command, RPC, or hook in wide and compact layouts and dark and light themes.
