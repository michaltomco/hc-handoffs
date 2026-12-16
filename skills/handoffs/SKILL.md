---
name: handoffs
description: >
  Compact the current conversation into a Matt Pocock-style handoff document in the OS temp directory, then
  optionally hand the work to another agent (Command Code `cmd` or Codex) in its own herdr-core space/tab and
  track it with hc-handoffs. Use when work is travelling to another agent, directory, or colleague, or when the
  user asks to hand off, delegate, or start a watched hand-off.
---

# Handoff documents

Write **one Markdown file** in the OS temporary directory (`$TMPDIR`, else `/tmp`; `%TEMP%` on Windows), not in the workspace.

Required constraints:

1. **Start with the date and time** the document was written.
2. **Staleness warning:** say every claim was true when written but may have moved on, and tell the next agent to check state (branches, PRs, issues) before acting.
3. **Include a `## Suggested skills` section** naming which skills the next agent should call with the Skill tool.
4. **Do not duplicate** content already in artifacts (specs, plans, ADRs, issues, commits, diffs). Reference them by path or URL instead. Keep the document compact.
5. **Redact sensitive information:** no API keys, tokens, passwords, or personally identifiable information.
6. If the user described what the next session is for, tailor the document to that focus.

Template:

```md
# Handoff — YYYY-MM-DD HH:MM

These claims were true when written and may have moved on. Check branches, PRs, and issues before acting.

## In flight
What is being worked on, why, and what is next.

## References
- `path/to/spec.md`
- https://github.com/owner/repo/pull/123

## Suggested skills
- handoffs

## Next session focus
What the next agent should do.
```

Point the next agent at the **file path** — never paste the document body into a shell command.

## Start a watched hand-off (herdr-core)

```bash
H=~/Projects/hc-handoffs/target/release/hc-handoffs   # server: ~/.local/bin/hc-handoffs
$H validate /tmp/handoff.md
$H start --doc /tmp/handoff.md --kind cmd --cwd /path/to/repo --dry-run
$H start --doc /tmp/handoff.md --kind cmd --cwd /path/to/repo --json
$H watch <attempt> --exit-on done --timeout 600
$H reply <attempt>
$H usage <attempt>
$H status
$H close --yes
```

On a PC with herdr-app: `alt+v` board, `alt+n` jump, `alt+r` reply, `alt+i` start, `alt+x` close finished, `alt+b` refresh.
Completion is agent idle/done plus the last reply read from the agent transcript.
