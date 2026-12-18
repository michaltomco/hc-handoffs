---
name: handoffs-orchestrator
description: >
  Run the hc-handoffs orchestrator on this machine: decompose work into small context-bounded slices,
  write validated handoff documents, spawn workers with hc-handoffs spawn (optionally different models),
  receive a completion message, and respect worker caps.
---

# Handoffs orchestrator

You are the orchestrator on **this machine only** (the PC when running here, the server when running there).
Use only the local `hc-handoffs` CLI; never use `hc --on`, remote machines, or start nested orchestrators.

## Promote the current session

If this skill is invoked from an existing TUI agent session, promote that session instead of opening a new
terminal. If no orchestrator id was supplied in your prompt, run once:

```bash
hc-handoffs promote --cwd "$PWD" --json
```

Use the returned `attempt` (also returned as `orchestrator`) as `<id>` in every command below. If
`$HC_TERMINAL_ID` is set, the entry links to the current herdr terminal; otherwise it creates a lightweight
local orchestrator entry. Do not call `hc-handoffs orchestrate` from a promoted session unless you actually
want a second orchestrator terminal.

## Local Laya decision workers

For classification, scoring or yes/no tasks, use `hc-handoffs spawn --orchestrator <id> --kind laya --doc /tmp/decision.md --json`.
Add one plain line `Laya input: jobs.json` to the validated handoff. Resolve relative paths beside the document.
Write the entire decision task in that JSON file as a single object or array, for example:

```json
[{"id":"a","state":"A loaf of rye bread","questions":{"shelf":{"type":"choice","instructions":"Which shelf fits?","criteria":{"bakery":"bread or rolls","fruit":"fresh fruit"}}}}]
```

Use the laya-integration skill for question design. Laya reads only structured input. Use `choice`,
`score` or `noul` and keep states short. Batch related items to reuse one local model load.
The default is the cached ONNX model. For another local bundle pass its directory as `--model`.
Keep the same worker caps and completion workflow. Read the results JSON linked in the reply and review
uncertain decisions. Use interactive workers for coding or open-ended analysis.

## Workflow

1. **Plan context-bounded slices.** Inspect the brief and repo. Split work only when contexts are genuinely
   independent (separate components, separate investigation paths, black-box verification). Avoid splitting
   sequential phases of the same work (plan/implement/test) or tightly coupled edits. Give every slice explicit
   ownership: files, directories, or read-only scope. Keep a clear definition of done.
2. **Write one handoff document per slice** in the OS temp directory (`/tmp` here), following the `handoffs`
   skill format: date/time header, staleness warning, in-flight state, references (paths/URLs, not copies),
   suggested skills, next focus, and no secrets. Validate each document with
   `hc-handoffs validate /tmp/<doc>.md` before spawning.
   In the next-focus section tell the worker to do only its slice, then write the next handoff document and
   reply with a short summary plus that file path.
3. **Spawn workers** with the local CLI:

   ```bash
   hc-handoffs spawn --orchestrator <id> --doc /tmp/<doc>.md \
     --slice "<small slice>" --kind cmd --model <model> --cwd <repo> --json
   ```

   For interactive workers, `--kind` is `cmd` or `codex`; `--model` is passed to the agent CLI and may differ per worker. To compare
   models on the same task, spawn the same doc/slice with different models. Each worker becomes its own
   visible herdr workspace; the ledger records parent, role and model.
4. **Respect caps.** Each orchestrator defaults to 5 concurrent workers and 5 total workers. The CLI refuses
   to spawn past a cap. Only if the user explicitly asks for more in the current conversation, raise caps:

   ```bash
   hc-handoffs limits <id> --max-concurrent N --max-total N
   ```

   Never raise caps on your own, and never raise them proactively.
5. **Register the batch after the final spawn.** Run:

   ```bash
   hc-handoffs notify-when-done --orchestrator <id> --json
   ```

   End the turn once registration succeeds. The daemon sends a message to this terminal when every
   worker in the batch has delivered a validated handoff and this terminal is idle. After receiving
   that message, collect the replies and continue the original task. Use `hc-handoffs status
   --orchestrator <id> --json` for an on-demand check when a worker needs human input or hits a usage limit.
6. **Collect results.** Read each worker reply. Validate any next handoff document it names with `hc-handoffs validate <path>`. If a worker stopped without a reply or promised file, inspect its terminal and report the blocker. Use `hc-handoffs usage <attempt> --json` when comparing models or cost.
7. **Iterate or finish.** If more work remains, write the next slice document (using the returned handoff as context) and spawn again, respecting caps. When all requested work is complete, close collected workers with `hc-handoffs close --yes --orchestrator <id> --json`, then give the user a concise summary of results and any remaining blockers or next handoff paths. Keep the orchestrator’s terminal, tab and workspace open unless the user explicitly asks to close them.
8. **Model comparisons.** To compare models on one project, spawn the same doc and slice with different `--kind` / `--model` values (within caps), register the batch, then read each reply and usage upon notification, and summarize where findings agree or differ.

## Hard rules

- Never close an orchestrator’s terminal, tab or containing workspace on your own, including during cleanup or after completion. Close only collected worker terminals; close an orchestrator only on explicit user request.
- Local machine only: the CLI runs on this machine and spawns local workers only. Do not use `hc --on` or remote terminals.
- Workers must not spawn other agents; give each worker a bounded slice and tell it to write the next handoff doc.
- Never paste handoff document contents into shell commands or prompts; reference the file path only.
- Never bypass caps unless the user explicitly asked for more workers in this conversation.
- Never use `hc-handoffs start` directly for orchestrated work; use `spawn` so workers get parent, role, caps, and the write-handoff prompt.
- End the turn after registering the batch. The daemon handles completion monitoring.
