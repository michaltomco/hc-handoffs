import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { theme, props, closeOverlay, checking, notify } from "herdr";
import { backend, focusTerminal, phaseColor, phaseLabel } from "./api.js";

export default class HandoffsBoard extends View {
  init(_props, cx) {
    this.entries = [];
    this.error = null;
    this.sel = 0;
    this.handle = cx.focus_handle();
    if (checking()) return;
    cx.timer.after(60, () => this.handle.focus());
    cx.spawn(async (cx) => {
      await this.load(cx);
    });
    cx.timer.every(2500, (cx) => {
      this.load(cx, false);
    });
  }

  async load(cx, refresh = true) {
    try {
      if (refresh) {
        await backend(["refresh", "--json"]);
      }
      const list = await backend(["status", "--json"]);
      this.entries = Array.isArray(list) ? list : [];
      if (this.sel >= this.entries.length) this.sel = Math.max(0, this.entries.length - 1);
      this.error = null;
    } catch (e) {
      this.error = String(e?.message || e);
    }
    cx.notify();
  }

  close() {
    closeOverlay(props().overlay);
  }

  key(e, cx) {
    const n = this.entries.length;
    if (e.key === "escape") {
      this.close();
      cx.stop_propagation();
      return;
    }
    if (e.key === "down") {
      if (n) this.sel = Math.min(n - 1, this.sel + 1);
    } else if (e.key === "up") {
      if (n) this.sel = Math.max(0, this.sel - 1);
    } else if (e.key === "enter") {
      const row = this.entries[this.sel];
      if (row) {
        focusTerminal(row.terminal || row.terminal_name);
        this.close();
      }
    } else if (e.key === "r") {
      this.load(cx, true);
    } else if (e.key === "c") {
      this.close();
      return;
    } else {
      return;
    }
    cx.stop_propagation();
    cx.notify();
  }

  render() {
    const t = theme();
    const entries = this.entries || [];
    const need = entries.filter((e) => ["needs_user", "startup_blocked", "ready", "limited"].includes(e.phase)).length;
    const rows = entries.map((e, i) => {
      const on = i === this.sel;
      const color = phaseColor(t, e.phase);
      const usage = e.usage?.tokens_summary || "";
      const fg = on ? t.accent_foreground : t.foreground;
      const secondary = on ? t.accent_foreground : t.muted;
      const accent2 = on ? t.accent_foreground : t.accent;
      return h_flex()
        .id(`ho-row-${i}`)
        .mx(4).px(10).h(32).rounded(7).gap(10).items_center().cursor_pointer()
        .when(on, (el) => el.bg(t.accent))
        .hover((s) => s.bg(on ? t.accent : t.hover))
        .on_click(() => {
          focusTerminal(e.terminal || e.terminal_name);
          this.close();
        })
        .child(div().w(92).text_size(11).text_color(on ? t.accent_foreground : color).child(phaseLabel(e.phase)))
        .child(div().w(190).truncate().font_semibold().text_color(fg).child(e.name || ""))
        .child(div().w(120).truncate().text_size(11).text_color(secondary)
          .child(e.role === "orchestrator" ? `orch / ${e.kind || ""}` : (e.model ? `${e.kind || ""} / ${e.model}` : (e.kind || ""))))
        .child(div().flex_1().truncate().text_size(11.5).text_color(fg).child(e.detail || e.attempt || ""))
        .child(div().w(140).truncate().text_size(10.5).text_color(accent2).child(usage));
    });
    return v_flex()
      .id("handoffs-board")
      .track_focus(this.handle)
      .on_key_down((e, cx) => this.key(e, cx))
      .w_full().min_h(0).p(18).gap(10)
      .bg(t.popover).text_size(13).text_color(t.foreground)
      .child(h_flex().items_center()
        .child(div().flex_1().text_size(15).font_semibold().text_color(t.accent).child("Hand-offs"))
        .child(div().text_size(11).text_color(t.foreground).mr(10).child(`${entries.length} tracked · ${need} need you`))
        .child(div().id("handoffs-board-esc").px(6).py(2).rounded(5).text_size(11).text_color(t.accent).cursor_pointer()
          .hover((s) => s.bg(t.hover).text_color(t.foreground)).on_click(() => this.close()).child("Esc")))
      .when(Boolean(this.error), (el) => el.child(div().text_size(12).text_color(t.blocked).child(this.error)))
      .when(!this.error && entries.length === 0, (el) => el.child(div().pt(18).text_size(12).text_color(t.foreground)
        .child("No hand-offs. Write a handoff document in temp, then alt+i (start).")))
      .when(entries.length > 0, (el) => el
        .child(h_flex().px(14).gap(10).text_size(10.5).text_color(t.accent)
          .child(div().w(92).child("STATE"))
          .child(div().w(190).child("NAME"))
          .child(div().w(120).child("KIND / MODEL"))
          .child(div().flex_1().child("DETAIL"))
          .child(div().w(140).child("USAGE")))
        .child(v_flex().id("ho-list").flex_1().min_h(0).overflow_hidden().gap(2).children(rows))
        .child(div().text_size(10.5).text_color(t.accent).child("j/k or arrows move · enter focus · r refresh · esc close")))
      .when(entries.length === 0 && !this.error, (el) => el.child(div().text_size(10.5).text_color(t.accent).child("esc close")));
  }
}
