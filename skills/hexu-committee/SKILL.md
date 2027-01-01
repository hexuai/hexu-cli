---
name: hexu-committee
description: Form a committee of two high-reasoning agents to step back, find the root cause, and produce a plan. Use when stuck, looping, tunnel-visioning, or facing a hard planning problem.
user-invocable: true
---

Two agents from contrasting profiles, with fresh context, plan a solution in parallel. Input: user request, conversation, and skill arguments.

Read the **hexu** skill (else **paseo**). Before creating members, call `list_profiles` and read every profile's `notes`.

## Members

Use profiles the user names. Else pick two with different reasoning styles, from different provider families when possible:

- one whose `notes` fit planning, research, or root-cause analysis
- one contrasting high-reasoning profile

If fewer than two fit, fill the gap via `list_providers`, `list_models`, `inspect_provider` and tell the user. Change members only if the user asks. Materialize each profile into `create_agent`.

## Rules

- End every prompt to a member with:

  ```
  Analysis only. Do NOT edit, create, or delete files. Do NOT write code.
  ```

- Go idle and trust the finish notification; models can reason for 15 to 30 minutes. Never poll, hurry, or interrupt.

## Workflow

1. Write a problem-level prompt.
2. Create both agents in parallel with that prompt, titled `[Committee] <task>`. Verify each one's parentage per **Agent delegation** in **hexu**.
3. Wait for both.
4. Pass their arguments between them until they converge.

Report the consensus, where they diverged, and how they resolved it.
