import { View, div } from "gpui-kit";
import { v_flex, h_flex, InputState, Input } from "gpui-base";
import { theme, props, closeOverlay, checking, notify, home } from "herdr";
import { activeContext, backend, focusTerminal } from "./api.js";

export default class HandoffsStart extends View {
  init(_props, cx) {
    this.cx = cx;
    this.docs = [];
    this.kind = "cmd";
    this.error = null;
    this.result = null;
    this.busy = false;
    this.mode = props()?.mode === "orchestrator" ? "orchestrator" : "handoff";
    const ctx = activeContext();
    this.machine = ctx.machine;
    this.contextCwd = ctx.cwd;
    this.homeProjects = `${home()}/Projects`;
    this.cwdPlaceholder = this.machine ? "/home/arch/Projects" : this.homeProjects;
    this.defaultCwd = this.machine === null ? this.homeProjects : (this.contextCwd || this.cwdPlaceholder);
    this.pathInput = InputState.new({ placeholder: "/tmp/handoff.md (optional for orchestrator)" });
    this.cwdInput = InputState.new({ placeholder: this.cwdPlaceholder });
    this.taskInput = InputState.new({ placeholder: "Task for the orchestrator (optional)" });
    this.modelInput = InputState.new({ placeholder: "Model (optional, passed as --model)" });
    this.pathInput.on("change", () => {});
    this.pathInput.on("submit", () => this.submit());
    this.cwdInput.on("change", () => {});
    this.cwdInput.on("submit", () => this.submit());
    this.taskInput.on("change", () => {});
    this.taskInput.on("submit", () => this.submit());
    this.modelInput.on("change", () => {});
    this.modelInput.on("submit", () => this.submit());
    this.handle = cx.focus_handle();
    if (checking()) return;
    cx.timer.after(80, () => (this.mode === "orchestrator" ? this.taskInput : this.pathInput).focus());
    cx.spawn(async (cx) => {
      await this.load();
      cx.notify();
    });
  }

  async load() {
    try {
      const d = await backend(["docs", "--json"], this.machine);
      this.docs = Array.isArray(d?.docs) ? d.docs : [];
      this.defaultCwd = this.machine === null ? this.homeProjects : (this.contextCwd || d?.default_cwd || this.cwdPlaceholder);
      if (this.mode !== "orchestrator" && !this.pathInput.value() && this.docs.length) {
        this.pathInput.set_value(this.docs[0].path);
      }
      if (!this.cwdInput.value()) this.cwdInput.set_value(this.defaultCwd);
      this.error = null;
    } catch (e) {
      this.error = String(e?.message || e);
    }
  }

  async submit() {
    if (this.busy) return;
    const doc = this.pathInput.value().trim();
    const cwd = this.cwdInput.value().trim() || this.defaultCwd;
    if (this.mode !== "orchestrator" && !doc) {
      this.error = "Pick or type a handoff document path.";
      this.cx.notify();
      return;
    }
    this.busy = true;
    this.error = null;
    this.result = null;
    this.cx.notify();
    try {
      if (this.mode === "orchestrator") {
        const args = ["orchestrate", "--kind", this.kind, "--cwd", cwd];
        const task = this.taskInput.value().trim();
        const model = this.modelInput.value().trim();
        if (doc) args.push("--doc", doc);
        if (model) args.push("--model", model);
        if (task) args.push("--task", task);
        args.push("--json");
        this.result = await backend(args, this.machine);
        const r = this.result || {};
        if (r.terminal) {
          notify({
            title: r.prompted ? `Orchestrator started: ${r.name}` : `Orchestrator needs you: ${r.name}`,
            body: r.prompted ? `Running in ${r.terminal_name || r.terminal}` : (r.note || "Answer the startup prompt in its terminal."),
            level: r.prompted ? "success" : "warning",
          });
          if (!r.prompted) focusTerminal(r.terminal, this.machine);
          this.close();
        }
      } else {
        this.result = await backend(["start", "--doc", doc, "--kind", this.kind, "--cwd", cwd, "--json"]);
        const r = this.result || {};
        if (r.terminal) {
          notify({
            title: r.prompted ? `Hand-off started: ${r.name}` : `Hand-off needs you: ${r.name}`,
            body: r.prompted ? `Running in ${r.terminal_name || r.terminal}` : (r.note || "Answer the startup prompt in its terminal."),
            level: r.prompted ? "success" : "warning",
            action: { name: "mod.open", args: { name: "handoffs-board" } },
          });
          if (!r.prompted) focusTerminal(r.terminal);
          this.close();
        }
      }
    } catch (e) {
      this.error = String(e?.message || e);
    }
    this.busy = false;
    this.cx.notify();
  }

  close() {
    closeOverlay(props().overlay);
  }

  key(e, cx) {
    if (e.key === "escape") {
      this.close();
      cx.stop_propagation();
    }
  }

  render() {
    const t = theme();
    const label = (text) => div().pt(12).pb(6).text_size(11.5).text_color(t.accent).child(text);
    const kindButton = (kind) => h_flex()
      .id(`ho-kind-${kind}`)
      .h(30).px(12).items_center().rounded(8).cursor_pointer()
      .border_1().border_color(this.kind === kind ? t.accent : t.input)
      .bg(this.kind === kind ? t.raised : t.background)
      .text_color(this.kind === kind ? t.foreground : t.muted)
      .hover((s) => s.bg(t.hover))
      .on_click(() => { this.kind = kind; this.cx.notify(); })
      .child(kind);
    const docRow = (d) => h_flex()
      .id(`ho-doc-${d.path}`)
      .px(9).h(28).gap(8).items_center().rounded(6).cursor_pointer()
      .hover((s) => s.bg(t.hover))
      .on_click(() => { this.pathInput.set_value(d.path); this.cx.notify(); })
      .child(div().w(28).text_size(10.5).text_color(d.ok ? t.accent : t.blocked).child(d.ok ? "ok" : "BAD"))
      .child(div().w(110).truncate().text_size(11).text_color(t.muted).child(d.date || ""))
      .child(div().flex_1().truncate().text_size(11.5).text_color(t.foreground).child(d.title || d.path));
    const actionButton = (id, text, primary, action) => h_flex()
      .id(id).h(30).px(12).items_center().rounded(8).cursor_pointer().border_1()
      .border_color(primary ? t.solid : t.input).bg(primary ? t.solid : t.raised)
      .text_color(primary ? t.solid_foreground : t.foreground).text_size(12)
      .hover((s) => s.opacity(0.88))
      .on_click(action)
      .child(text);
    return v_flex()
      .id("handoffs-start")
      .track_focus(this.handle)
      .on_key_down((e, cx) => this.key(e, cx))
      .w_full().min_h(0).p(18).gap(6)
      .bg(t.popover).text_size(13).text_color(t.foreground)
      .child(h_flex().items_center()
        .child(div().flex_1().text_size(15).font_semibold().text_color(t.accent)
          .child(this.mode === "orchestrator" ? "Start an orchestrator" : "Start a hand-off"))
        .child(div().id("handoffs-start-esc").px(6).py(2).rounded(5).text_size(11).text_color(t.accent).cursor_pointer()
          .hover((s) => s.bg(t.hover).text_color(t.foreground)).on_click(() => this.close()).child("Esc")))
      .when(this.mode === "orchestrator", (el) => el
        .child(label("Task for the orchestrator"))
        .child(Input.new(this.taskInput).h(34).px(9).rounded(8).border_1().border_color(t.input).bg(t.background)
          .text_size(12.5).text_color(t.foreground)))
      .child(label(this.mode === "orchestrator" ? "Handoff document (optional)" : (this.machine ? `Handoff document in temp on ${this.machine}` : "Handoff document in temp on this PC")))
      .child(Input.new(this.pathInput).h(34).px(9).rounded(8).border_1().border_color(t.input).bg(t.background)
        .text_size(12.5).text_color(t.foreground))
      .when(this.mode !== "orchestrator" && this.docs.length > 0, (el) => el
        .child(v_flex().id("ho-docs").max_h(144).overflow_hidden().gap(1)
          .children(this.docs.slice(0, 6).map((d) => docRow(d)))))
      .when(this.mode === "orchestrator", (el) => el
        .child(label("Model"))
        .child(Input.new(this.modelInput).h(34).px(9).rounded(8).border_1().border_color(t.input).bg(t.background)
          .text_size(12.5).text_color(t.foreground)))
      .child(label("Agent kind"))
      .child(h_flex().gap(8).child(kindButton("cmd")).child(kindButton("codex"))
        .when(this.mode !== "orchestrator", (el) => el.child(kindButton("laya"))))
      .child(label(this.machine ? `Working directory on ${this.machine}` : "Working directory on this PC"))
      .child(Input.new(this.cwdInput).h(34).px(9).rounded(8).border_1().border_color(t.input).bg(t.background)
        .text_size(12.5).text_color(t.foreground))
      .when(Boolean(this.error), (el) => el.child(div().pt(10).text_size(12).text_color(t.blocked).child(this.error)))
      .when(Boolean(this.result), (el) => el.child(div().pt(10).text_size(12).text_color(t.accent)
        .child(this.result?.prompted ? `Started ${this.result.name} in ${this.result.terminal}` : (this.result?.note || "Started"))))
      .child(h_flex().pt(16).gap(8).justify_end()
        .child(actionButton("ho-cancel", "Cancel", false, () => this.close()))
        .child(actionButton("ho-go", this.busy ? "Starting…" : "Start", true, () => this.submit())));
  }
}
