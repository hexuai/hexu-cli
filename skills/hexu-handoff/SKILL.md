---
name: hexu-handoff
description: Hand off the current task to another agent with full context. Use when the user says "handoff", "hand off", "hand this to", or wants to pass work to another agent.
user-invocable: true
---

Transfer the task to a fresh agent with **zero context**: the briefing must be self-contained. Input: user request, conversation, and skill arguments.

Read the **hexu** skill (else **paseo**). Before creating the agent, call `list_profiles` and read every profile's `notes`.

## Arguments

1. **Profile**: the one the user named, else the best `notes` match. None fits: `list_providers`, `list_models`, `inspect_provider`. Materialize it into `create_agent` per **hexu**.
2. **Isolation**: "in a worktree" / "worktree" -> `create_workspace` with `isolation: "worktree"` and a short branch name from the task.
3. **Task**: everything else.

## Briefing

```
## Task
[Imperative description]

## Context
[Why, and required background]

## Relevant files
- `path/to/file.ts` - [what it is, why it matters]

## Current state
[Done, working, not working]

## What was tried
- [Approach] - [why it failed or was abandoned]

## Decisions
- [Decision: rationale]

## Acceptance criteria
- [ ] [Criterion]

## Constraints
- [Must-not / must-preserve]
```

Carry the user's exact intent. Investigate-only -> "DO NOT edit files." Fix -> "implement the fix." Refactor -> "refactor, not rewrite."

## Launch

1. Use the current workspace, or call `create_workspace` with the requested isolation.
2. Call `create_agent` with title `[Handoff] <task>`, the briefing as `initialPrompt`, and `workspaceId` if placement must be explicit. Verify parentage per **Agent delegation** in **hexu**.
3. Give the user the agent and workspace, and say it stays in your subagent track until they detach it.

Never create it `detached` or detach it via CLI or wire: detaching is a user gesture in the subagents track. Do not wait or poll.
