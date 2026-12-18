# hc-handoffs

Watched hand-offs for **herdr-core** (`hc`), with Matt Pocock-style handoff documents and a `herdr-app` GUI mod.

- **Rust backend** (`target/release/hc-handoffs`): validates temp-dir handoff docs, launches agents in herdr-core
  (`hc run --bg … --label herdr.space=… --label herdr.tab=…`), prompts via `hc send`, tracks state via `hc get` +
  transcript files, and stores a ledger.
- **herdr-app mods** (`mods/handoffs-*`): a bottom bar with hotkeys, a board overlay, last-reply overlay and
  start overlay. They call the Rust backend on the server machine via `exec(..., { on: "contabo" })`.
- **Mobile**: agents launched by the backend run in server `herdr-core`, so the official Herdr phone app sees
  them (inbox/terminals/spaces via `herdr.space`/`herdr.tab` labels). Mobile can read and answer them; the custom
  board/hotkeys are desktop `herdr-app` only.

## Agent adapters

Interactive agents include `cmd` (Command Code) and `codex` (Codex). Laya runs finite local decision batches. Add an interactive agent by:
1. adding an entry in `ADAPTERS` in `src/agents.rs` (kind, aliases, argv),
2. adding a transcript locator/parser in `src/transcripts.rs` and the `match` arm in `Adapter::locate_transcript`.
Everything else (ledger, daemon, CLI, mod UI) is agent-agnostic.

## Laya workers

Use Node.js 20+ and a local ONNX bundle. To set up the default installation once, run:

```bash
npm install --prefix "$HOME/Projects/laya" @receptron/laya@0.1.2
cd "$HOME/Projects/laya"
node --input-type=module -e 'import { ensureBundle } from "./node_modules/@receptron/laya/dist/index.js"; await ensureBundle()'
```

Set `HC_LAYA_MODULE` to the absolute path of another installation’s `dist/index.js` if needed.
The worker uses the cached `receptron--laya-onnx/main` under `LAYA_CACHE` (default
`~/.cache/receptron-laya`) or a local directory supplied with `--model`. Inference is offline.

Put one line `Laya input: jobs.json` in a validated Markdown handoff. The path is absolute or
relative to the handoff. The JSON file contains one object or a nonempty array like this:

```json
[{"id":"a","state":"A loaf of rye bread","questions":{"shelf":{"type":"choice","instructions":"Which shelf fits?","criteria":{"bakery":"bread or rolls","fruit":"fresh fruit"}}}}]
```

```bash
hc-handoffs spawn --orchestrator "$orchestrator" --kind laya --doc /tmp/decision.md --json
hc-handoffs watch "$attempt" --exit-on done
hc-handoffs reply "$attempt" --json
```

Use the returned attempt ID for `watch` and `reply`. Standalone `start --kind laya` also works.
The JSON defines the entire task. Laya answers `choice`, `score` (ordered level strings) and
`noul` (yes/no) questions. It cannot execute free-form instructions or act as orchestrator.
Each batch loads the model once and processes jobs sequentially. Results preserve input order
and IDs (default zero-based index). The reply links the result array and validated handoff in
a private temporary directory alongside the input snapshot and transcript. Copy needed results
before temporary files expire. Review probabilities before using them to make changes.

## CLI

```bash
B=~/Projects/hc-handoffs/target/release/hc-handoffs
$B validate /tmp/handoff.md
$B start --doc /tmp/handoff.md --kind cmd --cwd /path/to/repo --dry-run --json
$B start --doc /tmp/handoff.md --kind cmd --cwd /path/to/repo --json
$B status [--json] [--all]
$B watch <attempt> --exit-on done --timeout 600
$B reply <attempt|name|terminal> --json
$B usage <attempt|name|terminal> --json
$B close [--yes] [--json]
$B jump --json
$B refresh --json
$B docs --json
$B adopt <terminal> [--doc /tmp/handoff.md] [--since ISO]
$B daemon --interval-ms 1000
```

State/ledger lives in `~/.local/state/hc-handoffs/ledger.jsonl`.

`start` creates a terminal in herdr-core with labels `herdr.space=sp-hc-<hash(cwd)>`,
`herdr.tab=tb-hc-<hash(attempt)>`, `hc_handoffs=<attempt>`, so herdr-app/mobile adopt it as a space/tab. If the
agent is waiting at a startup dialog, the daemon auto-prompts once it reports `idle`/`done` (config
`HC_HANDOFFS_AUTO_PROMPT=0` disables this).

Completion = agent idle/done + a transcript reply written after the prompt (no custom ACK/report contract).

## Hotkeys (`herdr-app` keys.json → `handoffs-bar` commands)

| Hotkey | Action |
|---|---|
| `alt+v` | Hand-offs board overlay |
| `alt+r` | last reply overlay |
| `alt+i` | start overlay (lists recent handoff docs on server temp, kind, cwd) |
| `alt+m` | toggle agents sidebar |
| `alt+x` | close completed handoff terminals with a validated output document |
| `alt+b` | recheck all hand-offs |

Mods also add command-palette entries.

Run `hc-handoffs close --json` to preview cleanup candidates. Cleanup requires a completed handoff terminal whose reply names a new Markdown handoff document that passes validation. A transcript error or usage-limit signal blocks cleanup.

## Server install

- Binary: `~/.local/bin/hc-handoffs`
- Daemon: `~/.config/systemd/user/hc-handoffs.service` (`hc-handoffs daemon --interval-ms 1000`)
- Handoff docs generated by agents live in the server's temp directory.
- The adapters prefer `~/.local/bin/<agent>` over `/usr/bin/<agent>` so updated user installs are used.

## herdr-app mods

Source lives in `mods/` and installed under `~/.config/herdr-app/mods/`:

- `handoffs-bar` — docked bottom bar + key command receiver + notifications
- `handoffs-board` — popup list, enter focuses terminal
- `handoffs-reply` — popup with transcript's last reply
- `handoffs-start` — popup listing server temp handoff docs, kind buttons, cwd input, Start

`backup-migrated-herdr.json` is the pre-install copy of the active layout.

## Orchestrator

`hc-handoffs orchestrate` launches a visible orchestrator agent terminal on **this machine** (local `hc` only;
it never uses `--on`). Its prompt references the `handoffs-orchestrator` skill, which teaches it to decompose
work into small context-bounded slices, write temp handoff docs, and spawn workers that appear as their own
herdr tabs. If you omit `--cwd`, it uses this machine's `~/Projects` when that directory exists,
otherwise the home directory.

```bash
hc-handoffs orchestrate --kind cmd --cwd /path/to/repo --task "..." --json
hc-handoffs promote --cwd /path/to/repo --json
hc-handoffs spawn --orchestrator <orch> --doc /tmp/slice.md --slice "..." --kind codex --model <model> --cwd /path/to/repo --json
hc-handoffs notify-when-done --orchestrator <orch> --json
hc-handoffs status --orchestrator <orch> --json
hc-handoffs reply <attempt> --json
hc-handoffs close --yes --orchestrator <orch> --json
hc-handoffs limits <orch> --max-concurrent N --max-total N
```

- **Batch completion:** After the final spawn, run `notify-when-done` and end the orchestrator turn. The daemon submits one message when every registered worker has delivered a validated handoff and the orchestrator is idle. Registration and delivery are recorded in the ledger.
- **Machine isolation:** PC orchestration uses the PC's local herdr-core + local state; server orchestration uses
  the server's local herdr-core + server state.
- **Models:** `--model` is passed as `--model` to the agent CLI (both `cmd` and `codex` support it); workers from
  the same orchestrator can use different models/kinds and share the same handoff doc for comparisons.
- **Caps:** each orchestrator defaults to 5 concurrent and 5 total workers; `spawn` refuses over cap. Raise caps
  with `limits` only when the user explicitly asks for more.
- **Visibility:** workers are launched with `--no-parent --outlive-parent --keep` and `herdr.space`/`herdr.tab`
  labels (`hc_role=worker`, `hc_orchestrator=<id>`), so each worker gets its own herdr workspace.
- **Transcript binding:** spawn records a baseline of existing transcript files in the repo folder and binds
  each worker to its own new transcript by timestamp, so multiple models in the same folder do not share replies.

## License

MIT - see [LICENSE](LICENSE).
