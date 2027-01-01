# Headless CLI and update channels

Run a turn against a running Hexu daemon. Pipe one UTF-8 prompt of up to 1 MiB
into stdin. The prompt is sent after EOF.

```sh
hexu headless --provider "$PROVIDER" < prompt.txt
hexu headless --resume "$AGENT_ID" < follow-up.txt
```

Set `PROVIDER` to a provider installed on the daemon host. A new local agent
uses your current directory by default. When creating a remote agent, pass the
daemon endpoint with `--host` and a directory on that host with `--cwd`. Use
the remote host's path syntax.
Resume accepts a full agent ID, a unique prefix or an exact title. The follow-up
queues behind active work on the existing agent.

Stdout always uses NDJSON. Each line is one JSON object:

- `session` gives the canonical `agent_id` and whether the agent was resumed.
- `event` carries live timeline data in `payload` for that agent.
- `result` gives `status`, `last_message` and `error` when the daemon reports the
  turn outcome. Save the `agent_id` for follow-up turns.

Exit codes include 0 for idle after completion, 2 for invalid input, 3 if the
resume target cannot be resolved, 6 for timeout, 11 for daemon or turn errors,
and 13 when the agent needs permission or input. Answer pending requests through
a connected client. The agent remains available after the headless command exits.
CLI and connection errors are reported on stderr.

## Update channels

The default `stable` channel uses published stable releases. Select `nightly`
to include published prereleases in normal version selection. Both channels
require matching release assets and retain the existing verification and
rollback rules. If the newest gateway release has no build for your platform,
Hexu looks for an earlier release with a compatible build. It keeps the
installed gateway if it is newer than the build it finds. Changing the
preference takes effect on the next release check.

```sh
hexu config set update-channel nightly
hexu update --check
hexu config unset update-channel
```
