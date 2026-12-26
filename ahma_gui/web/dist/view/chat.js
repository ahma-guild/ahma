// The conversation: a transcript, a quiet status line, and a box to type in.
// Slash commands are just text; the server answers them (or says it cannot here).
// Typing `/` lists them above the box, the ones this session does not run
// included, each with why: the list is the server's, and choosing from it only
// puts text in the box. The Commands button opens the same list for someone who
// would rather choose than type; there, choosing a complete command sends it.
// Typing `@` where a word starts lists the workspace's files above the box
// (SPEC R-GUI.17), and choosing one puts its path in the message. The rules
// are `mention.ts`'s; this wires the box's events to them and draws the list.
import { send } from "../act.js";
import { ApiError, findFiles } from "../api.js";
import { el, reconcile, setHidden, setText } from "../dom.js";
import { chatTargetName } from "../format.js";
import { renderBlocks } from "../md.js";
import { answer as mentionAnswer, note as mentionNote, onKey as mentionKey, open as openMention, opens, pasted, queryAt, replacement, rows as mentionRows, typed as mentionTyped } from "../mention.js";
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
const MENTION_ID = "mention-menu";
const MENTION_KEYS_ID = "mention-keys";
const fileId = (i) => `${MENTION_ID}-${i}`;
/** A file found: its path as the server sent it, and its size. */
function fileRow(file, i, active) {
    return el("div", { class: "slash-item", role: "option", id: fileId(i), "aria-selected": active, "data-index": i }, el("span", { class: "mention-path mono" }, file.path), el("span", { class: "mention-size quiet" }, file.size));
}
/** The files found for what is typed, or the server's words for why not. */
async function found(query) {
    try {
        return { ok: true, value: await findFiles(query) };
    }
    catch (err) {
        return { ok: false, why: err instanceof ApiError ? err.message : "Something went wrong finding files." };
    }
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
        placeholder: "Message, / for commands, @ for a file. Enter sends, Shift+Enter for a new line",
        "aria-label": "Message",
        "aria-controls": `${MENU_ID} ${MENTION_ID}`,
        "aria-expanded": false,
        "aria-autocomplete": "list",
    });
    const sendButton = el("button", { type: "button", class: "btn btn-primary" }, "Send");
    const commandsButton = el("button", { type: "button", class: "btn cmd-button", "aria-haspopup": "listbox", "aria-controls": MENU_ID, "aria-expanded": false }, "Commands");
    const menu = el("div", { class: "slash-menu", role: "listbox", id: MENU_ID, "aria-label": "Commands" });
    menu.hidden = true;
    // The `@` file list: its rows, what it says in place of them or under them,
    // and its keys on its bottom edge, as the terminal's list names them.
    const fileList = el("div", { class: "mention-list", role: "listbox", id: MENTION_ID, "aria-label": "Files", "aria-describedby": MENTION_KEYS_ID });
    const fileNote = el("div", { class: "mention-note", role: "status" });
    const fileKeys = el("div", { class: "mention-keys", id: MENTION_KEYS_ID }, "↑↓ choose · Enter or Tab insert · Esc close");
    const fileMenu = el("div", { class: "slash-menu mention-menu" }, fileList, fileNote, fileKeys);
    fileMenu.hidden = true;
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
    /** The `@` file list, while it is open. */
    let picker = null;
    /** The number of the last search made, so no two share one. */
    let searches = 0;
    /** The box says whether a list is open over it, and which of its rows is highlighted. */
    function describeBox() {
        const commandsOpen = offered.length > 0;
        input.setAttribute("aria-expanded", String(commandsOpen || picker !== null));
        let row = null;
        if (commandsOpen)
            row = active === NO_ROW ? null : optionId(active);
        else if (picker !== null && mentionRows(picker).length > 0)
            row = fileId(picker.active);
        if (row === null)
            input.removeAttribute("aria-activedescendant");
        else
            input.setAttribute("aria-activedescendant", row);
    }
    function drawMenu() {
        const open = offered.length > 0;
        setHidden(menu, !open);
        commandsButton.setAttribute("aria-expanded", String(open && browsing));
        describeBox();
        if (!open) {
            menu.replaceChildren();
            return;
        }
        menu.replaceChildren(...(grouped ? groups(offered, active) : offered.map((item, i) => option(item, i, i === active, false))));
        if (active !== NO_ROW)
            menu.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
    }
    function drawMention() {
        const p = picker;
        setHidden(fileMenu, p === null);
        describeBox();
        if (p === null) {
            fileList.replaceChildren();
            setText(fileNote, "");
            return;
        }
        const list = mentionRows(p);
        fileList.replaceChildren(...list.map((file, i) => fileRow(file, i, i === p.active)));
        setHidden(fileList, list.length === 0);
        const said = mentionNote(p);
        setText(fileNote, said ?? "");
        setHidden(fileNote, said === null);
        fileList.querySelector(`[data-index="${p.active}"]`)?.scrollIntoView({ block: "nearest" });
    }
    /** Show the list's next state, make its search, and take the answer if it is still the one waited for. */
    function runMention([next, search]) {
        const same = next === picker;
        picker = next;
        if (!same)
            drawMention();
        if (search === null)
            return;
        void found(search.query).then((result) => {
            if (picker === null)
                return;
            runMention(mentionAnswer(picker, search.id, result, ++searches));
        });
    }
    /** Close the list. What was typed stays in the box, as text. */
    function closeMention() {
        if (picker === null)
            return;
        picker = null;
        drawMention();
    }
    /** Where the cursor is, or nowhere while text is selected: a selection is not a name being typed. */
    function cursor() {
        return input.selectionStart === input.selectionEnd ? input.selectionStart : -1;
    }
    /** The text or the cursor moved: the list follows what is typed of the name, and closes when the name is over. */
    function followMention() {
        if (picker === null)
            return;
        const query = queryAt(input.value, cursor(), picker.start);
        if (query === null)
            closeMention();
        else
            runMention(mentionTyped(picker, query, ++searches));
    }
    /** After an edit of the box: follow the name being typed, or open the list for an `@` just typed. */
    function mentionOnEdit(event) {
        const kind = event instanceof InputEvent ? event.inputType : "";
        const commandsOpen = offered.length > 0;
        if (picker !== null) {
            // Pasted text ends the name, and the `/` list has the box's keys.
            if (commandsOpen || pasted(kind))
                closeMention();
            else
                followMention();
            return;
        }
        // Only a typed `@` opens it: one character, put in by a key.
        const typedAt = event instanceof InputEvent && kind === "insertText" && event.data === "@";
        const at = cursor();
        if (typedAt && !commandsOpen && opens(input.value, at))
            runMention(openMention(at - 1, ++searches));
    }
    /** Put the chosen file in the box, in place of `@` and what was typed after it. Nothing is sent. */
    function chooseFile(file) {
        if (picker === null)
            return;
        const at = cursor();
        // The name is over if the cursor has left it: then nothing is replaced.
        if (queryAt(input.value, at, picker.start) !== null) {
            const edit = replacement(input.value, picker.start, at, file);
            input.setRangeText(edit.insert, edit.from, edit.to, "end");
        }
        closeMention();
        refreshMenu();
    }
    /** A key the open file list takes for itself. False: the box handles it as usual. */
    function mentionKeydown(event) {
        if (event.isComposing)
            return false;
        // The cursor may have moved since the last key came up.
        followMention();
        if (picker === null)
            return false;
        const action = mentionKey(event.key, event.shiftKey, picker);
        switch (action.do) {
            case "pass":
                return false;
            case "move":
                picker = { ...picker, active: action.active };
                drawMention();
                return true;
            case "dismiss":
                closeMention();
                return true;
            case "choose":
                chooseFile(action.file);
                return true;
            case "hold":
                // A search is on its way: Enter must not send half a name.
                return true;
        }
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
    input.addEventListener("input", (event) => {
        browsing = false; // typing takes over: the list follows what is typed
        refreshMenu();
        mentionOnEdit(event);
    });
    input.addEventListener("blur", () => {
        closeMenu();
        closeMention();
    });
    input.addEventListener("focus", refreshMenu);
    // An arrow key or a click may have moved the cursor out of the name.
    input.addEventListener("keyup", followMention);
    input.addEventListener("click", followMention);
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
        closeMention();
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
    // mousedown here too, so the box keeps the focus and the cursor stays in the name.
    fileMenu.addEventListener("mousedown", (event) => {
        event.preventDefault();
        const row = event.target instanceof Element ? event.target.closest("[data-index]") : null;
        if (row === null || picker === null)
            return;
        const file = mentionRows(picker)[Number(row.dataset["index"])];
        if (file !== undefined)
            chooseFile(file);
    });
    transcript.addEventListener("scroll", () => {
        stick = transcript.scrollHeight - transcript.scrollTop - transcript.clientHeight < BOTTOM_SLACK_PX;
    });
    stop.addEventListener("click", () => void send({ type: "cancel_turn" }));
    async function submit() {
        const text = input.value;
        if (text.trim() === "" || sending)
            return; // never an empty message
        closeMention(); // the message goes as typed: the name is over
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
        if (menuKey(event) || mentionKeydown(event)) {
            event.preventDefault();
            return;
        }
        if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
            event.preventDefault();
            void submit();
        }
    });
    root.appendChild(el("section", { class: "panel chat", "aria-label": "Chat" }, el("div", { class: "panel-head" }, el("h2", { class: "panel-title" }, "Chat")), el("div", { class: "transcript-wrap" }, transcript, empty), el("div", { class: "chat-bar" }, status, stop), to, el("div", { class: "composer-wrap" }, menu, fileMenu, el("div", { class: "composer" }, commandsButton, input, sendButton))));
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
