import { exec, agents, run } from "herdr";

export const MACHINE = "contabo";
export const BIN = "/home/arch/.local/bin/hc-handoffs";

export async function backend(args) {
  const r = await exec(BIN, args, { on: MACHINE, timeout: 25000 });
  if (r.code !== 0) {
    throw new Error((r.stderr || r.stdout || `hc-handoffs exit ${r.code}`).trim());
  }
  const out = (r.stdout || "").trim();
  return out ? JSON.parse(out) : null;
}

export function focusTerminal(addr) {
  if (!addr) return;
  const full = addr.includes("/") ? addr : `${MACHINE}/${addr}`;
  const isAgent = (agents() || []).some((a) => a.address === full);
  if (isAgent) run("agent.focus", { terminal: full });
  else run("pane.focus", { terminal: full });
}

export function phaseColor(theme, phase) {
  if (phase === "needs_user" || phase === "startup_blocked" || phase === "gone" || phase === "limited") return theme.blocked;
  if (phase === "completed") return theme.accent;
  if (phase === "working" || phase === "prompted" || phase === "created") return theme.working;
  if (phase === "ready") return theme.accent;
  return theme.accent;
}

export function phaseLabel(phase) {
  return String(phase || "").replace(/_/g, " ");
}
