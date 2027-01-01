---
name: hexu-advisor
description: Spin up a single agent as an advisor for a second opinion on the current task. Use when the user says "advisor", "second opinion", "what does X think", or wants an outside take without delegating the work itself.
user-invocable: true
argument-hint: "[--profile <name>] <question or topic>"
---

# Hexu Advisor

Single agent. Reads the situation you are in and gives a judgment. You decide what to do; the advisor does not drive the work.

Use the user's request and current conversation as input, including any arguments supplied with the skill invocation. Optional syntax: `[--profile <name>] <question or topic>`.

## Prerequisites

Read the **hexu** skill (or **paseo** if **hexu** is not installed). Call `list_profiles` before choosing the advisor. Do not create the advisor until you have read the configured profiles and their `notes`.

## Picking the advisor

1. **User named a profile** (`--profile UI Work`) -> select it by name.
2. **Otherwise** choose the profile whose `notes` best fit the question. Match the actual work: design and approach, audit and review, or research and root-cause analysis.
3. **Contrast helps.** When several profiles fit, prefer a different provider family from your own so the second opinion is genuinely fresh.

Materialize the selected profile into `create_agent` as described by the **hexu** skill. If no profile fits, use provider discovery (`list_providers`, `list_models`, `inspect_provider`) as fallback.

## The briefing

The advisor has zero context. Make it self-contained:

- The question, sharply.
- What you have considered and what you have ruled out.
- Relevant files by path (do not paste whole files; let the advisor read them).
- Explicit ask: "give me a recommendation, with reasoning."

End with the no-edits suffix:

```
This is analysis only. Do NOT edit, create, or delete any files. Do NOT write code.
```

## Forwarded skills

If the user's request contains another skill reference, such as `/unslop`, `/skill:unslop`, or `$unslop`, the user is asking the advisor to run that skill against the current task. Examples:

- `/hexu-advisor /unslop` -> advisor runs `/unslop` on the current diff.
- `/hexu-advisor /unslop-risk` -> advisor does an unslop-risk review.
- `/hexu-advisor $diagnose this build failure` -> advisor invokes `/diagnose`.
- `/skill:hexu-advisor /skill:unslop` -> advisor runs the `unslop` skill on the current diff in Pi.
- `$hexu-advisor $unslop` -> advisor runs the `unslop` skill on the current diff in Codex.

Parse the forwarded skill name from the user's request (`/<name>`, `/skill:<name>`, or `$<name>`), excluding this skill's own invocation. In the briefing, tell the advisor explicitly:

```
Invoke the `<name>` skill against this task. Load it via the Skill tool before doing anything else.
```

Pass through any remaining arguments after the skill name as the skill's own input. The advisor (not you) runs the skill; you remain the orchestrator handing it the work.

## Launch and synthesize

Create the advisor agent with a `[Advisor] <topic>` title and the briefing as the initial prompt. Follow **Agent delegation** in the **hexu** skill to verify parentage. Wait for the result and synthesize the advisor's verdict and your recommendation.

## Persistent advisor

If the user wants ongoing input ("keep this advisor for the next few decisions"), do not archive after the first reply. Send follow-ups when you need another take. Archive when the user says they are done, or when the topic shifts and a fresh context would serve better.
