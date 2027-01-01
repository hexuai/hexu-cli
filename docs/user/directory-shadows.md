# Hide or redirect a directory on Linux

Install Bubblewrap (`bwrap`) and start the local daemon through Hexu. In **Settings > Local daemon > Mounts and daemon settings**, choose **+ .agents**, **+ Skills** or **+ Directory**. The first two presets hide `~/.agents` or just `~/.agents/skills` behind empty read-only tmpfs.

Choose **Bind** to show a different directory instead. Turning off **Read-only** lets writes reach that source. Writable empty mounts are temporary. Select **Workspace** to use the selected local workspace or enter its ID. Save the rules, then fully stop and start the daemon when safe. Stopping closes agents and terminals.

## Configure from the CLI

Each set replaces the entire list. For example, to hide skills globally and show a separate collection in one workspace, replace `wks_example` with its ID and use existing directories.

```sh
hexu config get directory-shadows
hexu config set directory-shadows '[
  {"target":"~/.agents/skills","readOnly":true},
  {"target":"~/.agents/skills","workspaceId":"wks_example","source":"~/alternate-skills","readOnly":true}
]'
```

Omit `source` for empty tmpfs. Rules default to enabled and writable in the CLI. Use `"enabled":false` to keep a rule inactive. Remove all rules with `hexu config unset directory-shadows`.

Use absolute paths or `~/` without symlinks, traversal, system roots or overlapping mounts. Workspace rules can replace the same global target. They require a Hexu server with workspace shadow support. Older servers ignore them. Each wrapped agent, terminal or lifecycle launch gets its own workspace mounts. Daemon-side discovery still sees the global view.

These mounts change the view at specific paths. Other host paths remain accessible, including bind sources. Use a separate isolation boundary for untrusted code.
