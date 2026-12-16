import { View, div } from "gpui-kit";
import { v_flex, h_flex } from "gpui-base";
import { theme, props, closeOverlay, checking, focused } from "herdr";
import { backend } from "./api.js";

export default class HandoffsReply extends View {
  init(_props, cx) {
    this.loading = true;
    this.error = null;
    this.source = "";
    this.reply = "";
    this.handle = cx.focus_handle();
    if (checking()) return;
    cx.timer.after(60, () => this.handle.focus());
    cx.spawn(async (cx) => {
      await this.load();
      cx.notify();
    });
  }

  async load() {
    const focusedTerminal = focused()?.terminal || null;
    try {
      let data;
      if (focusedTerminal) {
        try {
          data = await backend(["reply", "--json", focusedTerminal]);
        } catch (_) {
          data = await backend(["reply", "--json"]);
        }
      } else {
        data = await backend(["reply", "--json"]);
      }
      this.source = data?.source || "";
      this.reply = data?.reply || "";
      this.error = null;
    } catch (e) {
      this.error = String(e?.message || e);
      this.reply = "";
      this.source = "";
    }
    this.loading = false;
  }

  close() {
    closeOverlay(props().overlay);
  }

  key(e, cx) {
    if (e.key === "escape" || e.key === "q") {
      this.close();
      cx.stop_propagation();
    }
  }

  render() {
    const t = theme();
    return v_flex()
      .id("handoffs-reply")
      .track_focus(this.handle)
      .on_key_down((e, cx) => this.key(e, cx))
      .w_full().min_h(0).p(18).gap(10)
      .bg(t.popover).text_size(13).text_color(t.foreground)
      .child(h_flex().items_center()
        .child(div().flex_1().text_size(15).font_semibold().text_color(t.accent).child("Last reply"))
        .child(div().id("handoffs-reply-esc").px(6).py(2).rounded(5).text_size(11).text_color(t.accent).cursor_pointer()
          .hover((s) => s.bg(t.hover).text_color(t.foreground)).on_click(() => this.close()).child("Esc")))
      .when(this.loading, (el) => el.child(div().pt(10).text_color(t.foreground).child("Reading transcript…")))
      .when(Boolean(this.error), (el) => el.child(div().pt(10).text_color(t.blocked).child(this.error)))
      .when(Boolean(!this.loading && this.source), (el) => el.child(div().text_size(11).text_color(t.accent).truncate().child(this.source)))
      .when(Boolean(!this.loading && this.reply), (el) => el
        .child(div().flex_1().min_h(0).overflow_hidden().p(12).rounded(9).border_1().border_color(t.accent).bg(t.background)
          .text_size(12.5).text_color(t.foreground).child(this.reply)));
  }
}
