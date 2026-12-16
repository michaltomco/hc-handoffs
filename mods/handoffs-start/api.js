import { exec, agents, focused, home, panes, run, spaces } from "herdr";

export const MACHINE = "contabo";
export const BIN = "/home/arch/.local/bin/hc-handoffs";

export function activeContext() {
  const f = focused();
  const all = spaces() || [];
  const space = all.find((s) => s.id === f?.space)
    || all.find((s) => f?.tab && (s.tabs || []).some((t) => t.id === f.tab))
    || all.find((s) => s.active);
  const allPanes = panes() || [];
  const pane = allPanes.find((p) => p.pane === f?.pane) || allPanes.find((p) => p.focused);
  return {
    machine: space ? space.machine ?? null : null,
    cwd: f?.cwd || pane?.cwd || space?.folder || "",
  };
}

export async function backend(args, machine = MACHINE) {
  const bin = machine === null ? `${home()}/.local/bin/hc-handoffs` : BIN;
  const r = await exec(bin, args, { on: machine, timeout: 30000 });
  if (r.code !== 0) {
    throw new Error((r.stderr || r.stdout || `hc-handoffs exit ${r.code}`).trim());
  }
  const out = (r.stdout || "").trim();
  return out ? JSON.parse(out) : null;
}

export function focusTerminal(addr, machine = MACHINE) {
  if (!addr) return;
  const full = machine && !addr.includes("/") ? `${machine}/${addr}` : addr;
  const isAgent = (agents() || []).some((a) => a.address === full);
  if (isAgent) run("agent.focus", { terminal: full });
  else run("pane.focus", { terminal: full });
}
