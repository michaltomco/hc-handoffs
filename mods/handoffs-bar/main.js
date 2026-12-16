import { View, div } from "gpui-kit";
import { h_flex } from "gpui-base";
import { run, notify, theme, nextCommand, checking, openOverlay } from "herdr";
import { MACHINE, backend, focusTerminal } from "./api.js";

const ATTENTION = ["needs_user", "startup_blocked", "ready", "limited"];
const ACTIVE = ["working", "prompted", "created"];

export default class HandoffsBar extends View {
  init(_props, cx) {
    this.entries = [];
    this.error = null;
    this.phases = new Map();
    this.cx = cx;
    if (checking()) return;
    cx.spawn(async (cx) => {
      await this.refresh(cx, true);
    });
    cx.timer.every(2500, (cx) => {
      this.refresh(cx, false);
    });
    cx.spawn(async (cx) => {
      for (;;) {
        const command = await nextCommand();
        await this.command(command, cx);
        cx.notify();
      }
    });
  }

  async refresh(cx, initial) {
    try {
      const entries = await backend(["status", "--json"]);
      const list = Array.isArray(entries) ? entries : [];
      for (const e of list) {
        const prev = this.phases.get(e.attempt);
        if (prev && prev !== e.phase && ["needs_user", "startup_blocked", "ready", "limited", "completed", "gone"].includes(e.phase)) {
          notify({
            title: `Hand-offs: ${e.name} ${String(e.phase).replace(/_/g, " ")}`,
            body: e.detail || e.attempt,
            level: e.phase === "completed" ? "success" : e.phase === "gone" ? "error" : "warning",
            action: { name: "mod.open", args: { name: "handoffs-board" } },
          });
        }
        this.phases.set(e.attempt, e.phase);
      }
      this.entries = list;
      this.error = null;
    } catch (e) {
      this.error = String(e?.message || e);
      if (initial) this.entries = [];
    }
    cx.notify();
  }

  async command(command, cx) {
    try {
      if (command === "board") run("mod.open", { name: "handoffs-board" });
      else if (command === "reply") run("mod.open", { name: "handoffs-reply" });
      else if (command === "start") run("mod.open", { name: "handoffs-start" });
      else if (command === "orchestrate") openOverlay({ mod: "handoffs-start", kind: "popup", at: "top", offset: 40, width: 820, height: 0.68, props: { mode: "orchestrator" } });
      else if (command === "jump") {
        const e = await backend(["jump", "--json"]);
        if (e && e.terminal) focusTerminal(e.terminal);
        else notify({ title: "Hand-offs", body: "Nothing needs you right now." });
      } else if (command === "close-finished") {
        const r = await backend(["close", "--yes", "--json"]);
        const closed = (r?.closed || []).filter((x) => x.result === "closed").length;
        notify({
          title: "Hand-offs",
          body: closed ? `Closed ${closed} finished terminal${closed === 1 ? "" : "s"}.` : "No finished terminals to close.",
          level: closed ? "success" : "info",
          action: { name: "mod.open", args: { name: "handoffs-board" } },
        });
        await this.refresh(cx, false);
      } else if (command === "refresh") {
        await backend(["refresh", "--json"]);
        await this.refresh(cx, false);
        notify({ title: "Hand-offs", body: "Rechecked all hand-offs." });
      }
    } catch (e) {
      notify({ title: "Hand-offs error", body: String(e?.message || e), level: "error" });
    }
  }

  render() {
    const t = theme();
    if (this.error) {
      return h_flex()
        .id("handoffs-bar")
        .w_full().h_full().items_center().px(12).gap(10)
        .bg(t.chrome).text_size(11.5).text_color(t.blocked)
        .on_click(() => this.refresh(this.cx, false))
        .child(div().font_semibold().child("Hand-offs"))
        .child(div().truncate().child(`${MACHINE} unavailable — ${this.error}`));
    }
    const entries = this.entries || [];
    const need = entries.filter((e) => ATTENTION.includes(e.phase)).length;
    const working = entries.filter((e) => ACTIVE.includes(e.phase)).length;
    const done = entries.filter((e) => e.phase === "completed").length;
    const attention = entries.find((e) => ATTENTION.includes(e.phase));
    const latest = attention ||
      entries.slice().sort((a, b) => String(b.phase_ts || "").localeCompare(String(a.phase_ts || "")))[0];
    const countIcons = (glyph, count, color, label) => h_flex()
      .gap(4).items_center().flex_none().tooltip(`${count} ${label}`)
      .child(div().text_size(10.5).text_color(color).child(glyph))
      .child(div().text_color(count ? t.foreground : t.muted).child(String(count)));
    return h_flex()
      .id("handoffs-bar")
      .w_full().h_full().items_center().px(12).gap(12)
      .bg(t.chrome).text_size(11.5).text_color(t.foreground)
      .on_click(() => run("mod.open", { name: "handoffs-board" }))
      .child(div().font_semibold().text_color(t.accent).child("Hand-offs"))
      .child(h_flex().gap(10).items_center()
        .child(countIcons("\u25c6", need, t.blocked, "need you"))
        .child(countIcons("\u25cf", working, t.working, "working"))
        .child(countIcons("\u2713", done, t.accent, "done")))
      .when(Boolean(latest), (el) =>
        el.child(div().flex_1().truncate().text_color(attention ? t.blocked : t.accent)
          .child(`${latest.name} · ${String(latest.phase).replace(/_/g, " ")}${latest.detail ? " — " + latest.detail : ""}`)))
      .child(div().text_size(10.5).text_color(t.accent).child("alt+v board · alt+n jump · alt+i start"));
  }
}
