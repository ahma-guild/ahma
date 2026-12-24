// The dialog a command opened: /help, /intro, /scope, and the /model and
// /provider pickers. The server sends it as data and decides what closing or
// choosing does; this draws it and sends back which.
//
// It is not modal. A permission question is pinned above it (the layer sits
// under the top bar), and must stay readable and answerable while this is open.

import { send } from "../act.ts";
import { moveRow, sameDialog, startRow } from "../dialog.ts";
import { el, setHidden, setText } from "../dom.ts";
import type { Mounted } from "../dom.ts";
import type { Dialog, DialogChoice, DialogRow, DialogSection, Dialogs } from "../wire.ts";

const TITLE_ID = "dialog-title";

function row(r: DialogRow): HTMLElement {
  return el(
    "div",
    { class: "dlg-row" },
    r.term !== null && el("div", { class: "dlg-term mono" }, r.term),
    el("div", { class: "dlg-text" }, r.text),
  );
}

function section(s: DialogSection): HTMLElement {
  return el(
    "div",
    { class: "dlg-section" },
    s.heading !== null && el("h3", { class: "dlg-heading" }, s.heading),
    ...s.rows.map(row),
  );
}

function choice(c: DialogChoice): HTMLButtonElement {
  return el(
    "button",
    { type: "button", class: "dlg-choice", "aria-current": c.current },
    el("span", { class: "dlg-value mono" }, c.value),
    c.current && el("span", { class: "dlg-mark" }, "in use"),
  );
}

export function mount(root: HTMLElement): Mounted<Dialogs | null> {
  const title = el("h2", { class: "dlg-title", id: TITLE_ID });
  const close = el("button", { type: "button", class: "btn btn-small" }, "Close");
  // Focusable, so the arrow keys scroll a long help or tour.
  const body = el("div", { class: "dlg-body", tabindex: 0 });
  const panel = el(
    "div",
    { class: "dlg", role: "dialog", "aria-modal": "false", "aria-labelledby": TITLE_ID },
    el("div", { class: "dlg-head" }, title, close),
    body,
  );
  const layer = el("div", { class: "dlg-layer" }, panel);
  layer.hidden = true;
  root.append(layer);

  let shown: Dialog | null = null;
  let buttons: HTMLButtonElement[] = [];
  /** What had the keyboard before the dialog took it, to give it back. */
  let before: Element | null = null;

  function askClose(): void {
    if (shown !== null) void send({ type: "close_dialog", id: shown.id });
  }

  function draw(dialog: Dialog): void {
    setText(title, dialog.title);
    buttons = dialog.choices.map(choice);
    buttons.forEach((button, i) => {
      const value = dialog.choices[i]?.value;
      if (value === undefined) return;
      button.addEventListener("click", () => void send({ type: "choose_in_dialog", id: dialog.id, value }));
    });
    body.replaceChildren(
      ...dialog.sections.map(section),
      ...(buttons.length > 0 ? [el("div", { class: "dlg-choices" }, ...buttons)] : []),
    );
    body.scrollTop = 0;
  }

  function onKey(event: KeyboardEvent): void {
    if (shown === null || event.defaultPrevented) return;
    if (event.key === "Escape") {
      event.preventDefault();
      askClose();
      return;
    }
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (at < 0) return;
    const next = moveRow(event.key, at, buttons.length);
    if (next === null) return;
    event.preventDefault();
    buttons[next]?.focus();
  }

  close.addEventListener("click", askClose);
  // A click on the dimmed page around the dialog closes it; one inside does not.
  layer.addEventListener("click", (event) => {
    if (event.target === layer) askClose();
  });
  document.addEventListener("keydown", onKey);

  return {
    update(next) {
      const dialog = next?.open ?? null;
      if (sameDialog(shown, dialog)) return;
      const opened = dialog !== null && shown?.id !== dialog.id;
      const closed = dialog === null;
      if (shown === null) before = document.activeElement;
      shown = dialog;
      setHidden(layer, closed);
      if (dialog === null) {
        // The keyboard goes back to where the human was typing, unless they
        // have since put it somewhere else themselves (a question's button).
        const held = layer.contains(document.activeElement);
        body.replaceChildren();
        buttons = [];
        if (held && before instanceof HTMLElement && before.isConnected) before.focus();
        before = null;
        return;
      }
      draw(dialog);
      // The keyboard goes into a dialog when it opens, not each time its
      // rows are refreshed under someone already moving through them.
      if (opened) (buttons[startRow(dialog)] ?? body).focus();
    },
    destroy() {
      document.removeEventListener("keydown", onKey);
      layer.remove();
    },
  };
}
