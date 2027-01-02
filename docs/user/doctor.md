# hexu doctor

`hexu doctor` checks this computer and changes nothing. Each finding has a severity (`error`, `warning` or `info`) and, where one exists, the command that fixes it. Settings, Doctor in hexu-ui shows the same findings with buttons.

```sh
hexu doctor
hexu doctor --json | jq '.findings[] | select(.severity == "error")'
```

| Finding | Meaning | Fix |
| --- | --- | --- |
| `install.missing` | `hexu-server` is not installed | `hexu install` |
| `hosts.file` | Saved host file (`hosts.json` or UI config) could not be read or parsed | Inspect the reported path and fix invalid JSON |
| `relay.missing_key` | A relay host in `~/.hexu/ui/config.json` has no encryption key | Repair in Settings, Doctor, or pair the host again |
| `host.unavailable` | The daemon last saw a host in its `hosts.json` offline or with an error | Settings, Connection |
| `service.missing` | The daemon runs without a service | `hexu service install` |
| `service.failed` | The service failed | Check `hexu logs`, then run `hexu service restart` |
| `service.inactive` | The service is stopped | Run `hexu service start`. If the daemon was started outside the service, stop it first with `hexu stop`, which also stops agents and terminals |
| `service.disabled` | The service is disabled | `hexu service enable` |
| `service.legacy_program`, `service.legacy_home`, `service.linked_program` | The service file has former names, or on macOS a link | `hexu migrate --fix` |
| `service.incomplete_agent`, `service.short_path` | The LaunchAgent lacks `RunAtLoad`, `KeepAlive` or a `PATH` with Homebrew and `~/.local/bin` | Remove and install the service |
| `service.missing_program` | The program of the service does not exist | `hexu install`, then `hexu migrate --fix` |
| `home.split`, `home.leftover` | The daemon home has a second folder with data | By hand, because both can hold sessions |
| `home.unmigrated` | `~/.hexu/server/paseo` does not exist yet | `hexu migrate --fix` |
| `home.broken_link` | The daemon home links to a folder that is gone | Connect the drive or delete the link |
| `install.broken_current`, `links.stale_hexud` | A release or launcher link is broken | `hexu install` |
| `links.legacy_hexud` | The former launcher still exists | Run `hexu install` if the `hexu-server` launcher is missing. If both exist, remove the former launcher once no scripts or services need it |
| `path.missing`, `path.shadowed` | The shell does not find the hexu launchers, or finds another program first | The printed command |
| `plugin.failed`, `plugin.missing_helper` | A plugin that is on did not start, or its program is missing | Settings, Plugins, or the printed command |
| `plugin.duplicate`, `plugin.shadows_bundled` | A local copy runs beside or in place of a bundled plugin | Settings, Plugins |
| `skills.outdated` | Installed bundled skills are older than the current release | `hexu skills update` or Settings, Skills |
| `crash.recent` | A component crashed in the last 7 days | Settings, Bug reports |

If Doctor reports missing Alias entry points after a switch to upstream Paseo, follow the [Alias loader recovery steps](https://github.com/hexuai/hexu/blob/main/docs/migration.md#restore-the-original-alias-plugin). The existing settings files stay in the shared daemon home.

The report never holds relay keys or pairing links. `--home` leaves out the service and home checks. `issues` in the JSON output lists errors and warnings as plain text for older versions of hexu-ui.
