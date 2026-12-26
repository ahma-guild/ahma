// The dialog a command opened: /help, /intro, /scope, the /model and /provider
// pickers, and in ahma's own window /connect and /settings. The server sends it as
// data and decides what closing, choosing or a row's button does; this draws it
// and sends back which.
//
// It is not modal. A permission question is pinned above it (the layer sits
// under the top bar), and must stay readable and answerable while this is open.
import { send } from "../act.js";
import { foundRow, keepsPlace, moveRow, rowIntent, rowKey, sameDialog, startRow } from "../dialog.js";
import { el, setHidden, setText } from "../dom.js";
const TITLE_ID = "dialog-title";
function row(dialog, r) {
    const intent = rowIntent(dialog, r);
    let button = null;
    if (intent !== null && r.action !== null) {
        const label = r.action.label;
        // "Turn on" alone does not say what to someone who hears only the button.
        const name = r.term === null ? label : `${label}: ${r.term}`;
        button = el("button", { type: "button", class: "btn btn-small", "aria-label": name }, label);
        button.addEventListener("click", (event) => {
            // The second click of a double-click would press the button that took
            // this one's place, and undo it.
            if (event.detail < 2)
                void send(intent);
        });
    }
    const node = el("div", { class: button === null ? "dlg-row" : "dlg-row dlg-row-act", "data-tone": r.tone ?? undefined }, r.term !== null && el("div", { class: "dlg-term mono" }, r.term), el("div", { class: "dlg-text" }, r.text), button);
    return { node, button };
}
function choice(c) {
    return el("button", { type: "button", class: "dlg-choice", "aria-current": c.current }, el("span", { class: "dlg-value mono" }, c.value), c.current && el("span", { class: "dlg-mark" }, "in use"));
}
export function mount(root) {
    const title = el("h2", { class: "dlg-title", id: TITLE_ID });
    const close = el("button", { type: "button", class: "btn btn-small" }, "Close");
    // Outside what scrolls, so a result is seen whichever row was pressed.
    const status = el("p", { class: "dlg-status", role: "status" });
    // Focusable, so the arrow keys scroll a long help or tour.
    const body = el("div", { class: "dlg-body", tabindex: 0 });
    const panel = el("div", { class: "dlg", role: "dialog", "aria-modal": "false", "aria-labelledby": TITLE_ID }, el("div", {}, el("div", { class: "dlg-head" }, title, close), status), body);
    const layer = el("div", { class: "dlg-layer" }, panel);
    layer.hidden = true;
    root.append(layer);
    let shown = null;
    let buttons = [];
    /** The rows on screen, by `rowKey`. */
    let rows = new Map();
    /** What had the keyboard before the dialog took it, to give it back. */
    let before = null;
    function askClose() {
        if (shown !== null)
            void send({ type: "close_dialog", id: shown.id });
    }
    function draw(dialog) {
        setText(title, dialog.title);
        setText(status, dialog.status ?? "");
        rows = new Map();
        const sections = dialog.sections.map((s, i) => {
            const drawn = s.rows.map((r, j) => {
                const made = row(dialog, r);
                rows.set(rowKey(i, j), made);
                return made.node;
            });
            return el("div", { class: "dlg-section" }, s.heading !== null && el("h3", { class: "dlg-heading" }, s.heading), ...drawn);
        });
        buttons = dialog.choices.map(choice);
        buttons.forEach((button, i) => {
            const value = dialog.choices[i]?.value;
            if (value === undefined)
                return;
            button.addEventListener("click", () => void send({ type: "choose_in_dialog", id: dialog.id, value }));
        });
        body.replaceChildren(...sections, ...(buttons.length > 0 ? [el("div", { class: "dlg-choices" }, ...buttons)] : []));
    }
    function onKey(event) {
        if (shown === null || event.defaultPrevented)
            return;
        if (event.key === "Escape") {
            event.preventDefault();
            askClose();
            return;
        }
        const at = buttons.indexOf(document.activeElement);
        if (at < 0)
            return;
        const next = moveRow(event.key, at, buttons.length);
        if (next === null)
            return;
        event.preventDefault();
        buttons[next]?.focus();
    }
    close.addEventListener("click", askClose);
    // A click on the dimmed page around the dialog closes it; one inside does not.
    layer.addEventListener("click", (event) => {
        if (event.target === layer)
            askClose();
    });
    document.addEventListener("keydown", onKey);
    return {
        update(next) {
            const dialog = next?.open ?? null;
            if (sameDialog(shown, dialog))
                return;
            const opened = dialog !== null && shown?.id !== dialog.id;
            const closed = dialog === null;
            if (shown === null)
                before = document.activeElement;
            const kept = dialog !== null && keepsPlace(shown, dialog);
            const lookedFor = foundRow(dialog);
            const moved = lookedFor !== null && (!kept || lookedFor !== foundRow(shown));
            shown = dialog;
            setHidden(layer, closed);
            if (dialog === null) {
                // The keyboard goes back to where the human was typing, unless they
                // have since put it somewhere else themselves (a question's button).
                const held = layer.contains(document.activeElement);
                body.replaceChildren();
                setText(status, "");
                buttons = [];
                rows = new Map();
                if (held && before instanceof HTMLElement && before.isConnected)
                    before.focus();
                before = null;
                return;
            }
            const scrolled = kept ? body.scrollTop : 0;
            const pressed = [...rows].find(([, r]) => r.button !== null && r.button === document.activeElement)?.[0];
            draw(dialog);
            body.scrollTop = scrolled;
            // The button that had the keyboard was drawn again: its row's new one has it.
            if (kept && pressed !== undefined)
                (rows.get(pressed)?.button ?? body).focus({ preventScroll: true });
            // The keyboard goes into a dialog when it opens, not each time its
            // rows are refreshed under someone already moving through them.
            if (opened)
                (buttons[startRow(dialog)] ?? body).focus();
            if (moved && lookedFor !== null)
                rows.get(lookedFor)?.node.scrollIntoView({ block: "center" });
        },
        destroy() {
            document.removeEventListener("keydown", onKey);
            layer.remove();
        },
    };
}
