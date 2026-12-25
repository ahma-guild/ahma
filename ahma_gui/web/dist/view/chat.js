// The conversation: a transcript, a quiet status line, and a box to type in.
// Slash commands are just text; the server answers them (or says it cannot here).
// Typing `/` lists them above the box, the ones this session does not run
// included, each with why: the list is the server's, and choosing from it only
// puts text in the box. The Commands button opens the same list for someone who
// would rather choose than type; there, choosing a complete command sends it.
import { send } from "../act.js";
import { el, reconcile, setHidden, setText } from "../dom.js";
import { chatTargetName } from "../format.js";
import { renderBlocks } from "../md.js";
import { NO_ROW, browse, browseChoice, browseKey, firstRunnable, headingAt, matches, onKey, pick } from "../slash.js";
const BOTTOM_SLACK_PX = 24;
const entryKey = (e) => `${e.kind}:${e.id}`;
function details(cls, summary, ...body) {
    return el("details", { class: cls }, el("summary", {}, summary), ...body);
}
/** Entries are patched in place; one whose content did not change is left alone. */
function createEntry(first) {
    let sig = "";
    switch (first.kind) {
        case "user": {
            const body = el("div", { class: "msg-text" });
            const node = el("div", { class: "msg msg-user" }, body);
            return {
                node,
                patch(e) {
                    if (e.kind === "user")
                        setText(body, e.text);
                },
            };
        }
        case "assistant": {
            const body = el("div", { class: "md" });
            const node = el("div", { class: "msg msg-assistant" }, body);
            return {
                node,
                patch(e) {
                    if (e.kind !== "assistant")
                        return;
                    const next = JSON.stringify(e.blocks);
                    if (next !== sig) {
                        sig = next;
                        body.replaceChildren(...renderBlocks(e.blocks));
                    }
                    node.dataset["streaming"] = String(e.streaming);
                },
            };
        }
        case "thinking": {
            const label = el("span", {});
            const text = el("pre", { class: "thinking-text" });
            const node = details("msg msg-thinking", label, text);
            return {
                node,
                patch(e) {
                    if (e.kind !== "thinking")
                        return;
                    setText(label, e.streaming ? "Thinking…" : "Thought");
                    setText(text, e.text);
                },
            };
        }
        case "tool": {
            const name = el("span", { class: "tool-name mono" });
            const title = el("span", { class: "tool-title" });
            const state = el("span", { class: "tag" });
            const args = el("pre", { class: "tool-pre mono" });
            const result = el("pre", { class: "tool-pre mono" });
            const resultLabel = el("div", { class: "tool-label quiet" }, "Result");
            const node = details("msg msg-tool", el("span", { class: "tool-sum" }, name, title, state), el("div", { class: "tool-label quiet" }, "Arguments"), args, resultLabel, result);
            return {
                node,
                patch(e) {
                    if (e.kind !== "tool")
                        return;
                    setText(name, e.name);
                    setText(title, e.title);
                    setText(state, e.failed ? "failed" : e.result === null ? "running" : "");
                    state.className = e.failed ? "tag tag-danger" : "tag";
                    setHidden(state, !e.failed && e.result !== null);
                    setText(args, e.args);
                    setHidden(resultLabel, e.result === null);
                    setHidden(result, e.result === null);
                    setText(result, e.result ?? "");
                    node.dataset["failed"] = String(e.failed);
                },
            };
        }
        case "notice": {
            const body = el("div", {});
            const node = el("div", { class: "msg msg-notice", role: "note" }, body);
            return {
                node,
                patch(e) {
                    if (e.kind === "notice")
                        setText(body, e.text);
                },
            };
        }
    }
}
const MENU_ID = "slash-menu";
const optionId = (i) => `${MENU_ID}-${i}`;
/** A row. Grouped, it leads with the title a menu uses; narrowed by typing, with what is typed. */
function option(item, i, active, grouped) {
    const refused = item.refused !== null;
    const row = el("div", {
        class: refused ? "slash-item slash-refused" : "slash-item",
        role: "option",
        id: optionId(i),
        "aria-selected": active,
        "aria-disabled": refused,
        "data-index": i,
    });
    if (grouped) {
        row.append(el("span", { class: "slash-title" }, item.title), el("span", { class: "slash-usage mono" }, item.command));
    }
    else {
        row.append(el("span", { class: "slash-cmd mono" }, item.command), el("span", { class: "slash-about" }, item.about));
    }
    if (item.refused !== null)
        row.appendChild(el("span", { class: "slash-why" }, `Not here: ${item.refused}`));
    return row;
}
/** The rows of a grouped menu: one group per category, under its heading. */
function groups(list, active) {
    const out = [];
    let group = null;
    list.forEach((item, i) => {
        const heading = headingAt(list, i);
        if (heading !== null || group === null) {
            group = el("div", { class: "slash-group", role: "group", "aria-label": heading ?? "" });
            group.appendChild(el("div", { class: "slash-head", "aria-hidden": true }, heading ?? ""));
            out.push(group);
        }
        group.appendChild(option(item, i, i === active, true));
    });
    return out;
}
export function mount(root) {
    // Who the next message goes to, beside where it is typed, and the way back.
    const toName = el("span", { class: "chat-to-name" });
    const toAhma = el("button", { type: "button", class: "btn btn-small btn-quiet" }, "Talk to ahma instead");
    const to = el("div", { class: "chat-to" }, el("span", { class: "quiet" }, "To"), toName, toAhma);
    toAhma.addEventListener("click", () => void send({ type: "chat_with_ahma" }));
    const transcript = el("div", { class: "transcript", role: "log", "aria-live": "off", tabindex: 0, "aria-label": "Conversation" });
    const empty = el("p", { class: "empty" }, "Nothing said yet. Ask something below, or type / for commands.");
    const status = el("div", { class: "chat-status quiet", role: "status" });
    const stop = el("button", { type: "button", class: "btn btn-small" }, "Stop");
    const input = el("textarea", {
        class: "input chat-input",
        rows: 2,
        placeholder: "Message, or / for commands — Enter sends, Shift+Enter for a new line",
        "aria-label": "Message",
        "aria-controls": MENU_ID,
        "aria-expanded": false,
        "aria-autocomplete": "list",
    });
    const sendButton = el("button", { type: "button", class: "btn btn-primary" }, "Send");
    const commandsButton = el("button", { type: "button", class: "btn cmd-button", "aria-haspopup": "listbox", "aria-controls": MENU_ID, "aria-expanded": false }, "Commands");
    const menu = el("div", { class: "slash-menu", role: "listbox", id: MENU_ID, "aria-label": "Commands" });
    menu.hidden = true;
    const entries = new Map();
    let stick = true;
    let sending = false;
    let commands = [];
    let categories = [];
    /** The Commands button opened the menu: it lists everything, whatever the box holds. */
    let browsing = false;
    /** The open menu is the whole list under its categories, not one narrowed by typing. */
    let grouped = false;
    /** What the menu lists now; empty when it is closed. */
    let offered = [];
    let active = 0;
    /** Esc closed the menu for this text; typing opens it again. */
    let dismissedFor = null;
    function drawMenu() {
        const open = offered.length > 0;
        setHidden(menu, !open);
        input.setAttribute("aria-expanded", String(open));
        commandsButton.setAttribute("aria-expanded", String(open && browsing));
        if (!open) {
            menu.replaceChildren();
            input.removeAttribute("aria-activedescendant");
            return;
        }
        menu.replaceChildren(...(grouped ? groups(offered, active) : offered.map((item, i) => option(item, i, i === active, false))));
        if (active === NO_ROW) {
            input.removeAttribute("aria-activedescendant");
            return;
        }
        input.setAttribute("aria-activedescendant", optionId(active));
        menu.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
    }
    /** Re-read the box: what it holds decides whether the menu is open and on what. */
    function refreshMenu() {
        const text = input.value;
        if (text !== dismissedFor)
            dismissedFor = null;
        // Nothing narrows the list yet: the button opened it, or only `/` is typed.
        const whole = browsing || text === "/";
        let next = [];
        if (browsing || text !== dismissedFor)
            next = whole ? browse(commands, categories) : matches(commands, text);
        const same = whole === grouped && next.length === offered.length && next.every((item, i) => item === offered[i]);
        offered = next;
        grouped = whole;
        // Typed, a choice only fills the box, so the first that runs is ready.
        // From the button a choice is sent: no row until an arrow moves to one.
        if (!same)
            active = browsing ? NO_ROW : firstRunnable(offered);
        drawMenu();
    }
    function closeMenu() {
        browsing = false;
        offered = [];
        drawMenu();
    }
    /** Put the chosen command in the box. False when choosing changes nothing. */
    function choose(i) {
        const item = offered[i];
        if (item === undefined)
            return false;
        if (browsing) {
            const choice = browseChoice(item, input.value);
            if (choice.do === "none")
                return false;
            browsing = false;
            if (choice.do === "fill") {
                input.value = choice.text;
                input.setSelectionRange(choice.text.length, choice.text.length);
            }
            else {
                // Sent as it is. The box, and a message being written in it, stay as they were.
                void send({ type: "submit", text: choice.text });
                dismissedFor = input.value;
            }
            refreshMenu();
            return true;
        }
        const next = pick(item, input.value);
        if (next === null)
            return false;
        input.value = next;
        input.setSelectionRange(next.length, next.length);
        refreshMenu();
        return true;
    }
    /** A key the open menu takes for itself. False: the box handles it as usual. */
    function menuKey(event) {
        if (event.isComposing)
            return false;
        if (browsing) {
            const key = browseKey(event.key, event.shiftKey, offered.length, active);
            switch (key.do) {
                case "pass":
                    return false;
                case "move":
                    active = key.active;
                    drawMenu();
                    return true;
                case "dismiss":
                    browsing = false;
                    dismissedFor = input.value;
                    refreshMenu();
                    return true;
                case "choose":
                    // Enter is the menu's even on a row that does nothing: it must
                    // never send the message in the box instead.
                    choose(key.active);
                    return true;
                case "none":
                    return true;
            }
        }
        const action = onKey(event.key, event.shiftKey, offered, active, input.value);
        switch (action.do) {
            case "pass":
                return false;
            case "move":
                active = action.active;
                drawMenu();
                return true;
            case "dismiss":
                browsing = false;
                dismissedFor = input.value;
                refreshMenu();
                return true;
            case "complete":
                return choose(active);
        }
    }
    input.addEventListener("input", () => {
        browsing = false; // typing takes over: the list follows what is typed
        refreshMenu();
    });
    input.addEventListener("blur", closeMenu);
    input.addEventListener("focus", refreshMenu);
    // The keys of the menu are read from the box, so the box keeps the focus:
    // mousedown must not take it, and a click from the keyboard gives it back.
    commandsButton.addEventListener("mousedown", (event) => event.preventDefault());
    commandsButton.addEventListener("click", () => {
        const open = browsing && offered.length > 0;
        browsing = !open;
        if (open)
            dismissedFor = input.value;
        if (document.activeElement !== input)
            input.focus();
        refreshMenu();
    });
    // mousedown, not click: the box must keep focus, or its blur closes the menu first.
    menu.addEventListener("mousedown", (event) => {
        event.preventDefault();
        const row = event.target instanceof Element ? event.target.closest("[data-index]") : null;
        if (row === null)
            return;
        const i = Number(row.dataset["index"]);
        active = i;
        if (!choose(i))
            drawMenu();
    });
    transcript.addEventListener("scroll", () => {
        stick = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < BOTTOM_SLACK_PX;
    });
    stop.addEventListener("click", () => void send({ type: "cancel_turn" }));
    async function submit() {
        const text = input.value;
        if (text.trim() === "" || sending)
            return; // never an empty message
        sending = true;
        try {
            if (await send({ type: "submit", text })) {
                input.value = "";
                stick = true;
                refreshMenu();
            }
        }
        finally {
            sending = false;
        }
    }
    sendButton.addEventListener("click", () => void submit());
    input.addEventListener("keydown", (event) => {
        if (menuKey(event)) {
            event.preventDefault();
            return;
        }
        if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
            event.preventDefault();
            void submit();
        }
    });
    root.appendChild(el("section", { class: "panel chat", "aria-label": "Chat" }, el("div", { class: "panel-head" }, el("h2", { class: "panel-title" }, "Chat")), el("div", { class: "transcript-wrap" }, transcript, empty), el("div", { class: "chat-bar" }, status, stop), to, el("div", { class: "composer-wrap" }, menu, el("div", { class: "composer" }, commandsButton, input, sendButton))));
    const list = el("div", { class: "entries" });
    transcript.appendChild(list);
    return {
        update(chat) {
            if (chat === null)
                return;
            const keepBottom = stick;
            setHidden(empty, chat.entries.length > 0);
            reconcile(list, entries, chat.entries, entryKey, createEntry);
            setText(toName, chatTargetName(chat));
            to.dataset["window"] = String(chat.target !== null);
            setHidden(toAhma, chat.target === null);
            const turn = chat.turn;
            setText(status, turn === null ? "" : `${turn.phase.replaceAll("-", " ")}${turn.tool === null ? "" : ` · ${turn.tool}`}`);
            setHidden(stop, turn === null);
            if (keepBottom)
                transcript.scrollTop = transcript.scrollHeight;
        },
        setCommands(next) {
            commands = next?.items ?? [];
            categories = next?.categories ?? [];
            if (document.activeElement === input)
                refreshMenu();
        },
    };
}
