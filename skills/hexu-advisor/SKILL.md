---
name: hexu-advisor
description: Get a second opinion on the current task from one advisor agent. Use when the user says "advisor", "second opinion", "what does X think", or wants an outside take without delegating the work.
user-invocable: true
argument-hint: "[--profile <name>] <question or topic>"
---

The advisor judges; you decide and do the work. Input: user request, conversation, and skill arguments.

Read the **hexu** skill (else **paseo**). Before creating the advisor, call `list_profiles` and read every profile's `notes`.

## Pick

1. The profile the user named (`--profile UI Work`).
2. Else the one whose `notes` best fit the question: design/approach, audit/review, or research/root cause. If several fit, prefer a provider family other than yours.
3. None fits: `list_providers`, `list_models`, `inspect_provider`.

Materialize the profile into `create_agent` per **hexu**.

## Brief

The advisor has zero context. Include:

- The question, sharply.
- What you considered and ruled out.
- Relevant file paths, not contents.
- "Give me a recommendation, with reasoning."

End with:

```
Analysis only. Do NOT edit, create, or delete files. Do NOT write code.
```

## Forwarded skills

Another skill reference in the request (`/<name>`, `/skill:<name>`, `$<name>`; not this skill's own invocation) means the advisor, not you, runs that skill on the current task, e.g. `/hexu-advisor $diagnose this build failure`. Add to the briefing, with remaining arguments as the skill's input:

```
Invoke the `<name>` skill against this task. Load it via the Skill tool before anything else.
```

## Launch

Call `create_agent` with title `[Advisor] <topic>` and the briefing as `initialPrompt`. Verify parentage per **Agent delegation** in **hexu**. Wait, then report the advisor's verdict and your recommendation.

If the user wants ongoing input, do not archive after the first reply; send follow-ups. Archive when the user is done or a new topic needs fresh context.
