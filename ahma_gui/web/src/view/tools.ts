// What ahma can call (SPEC R-GUI.13): ahma's own tools, then each external MCP
// server and what was found on it. A view only: nothing here changes a server.
// Whether the panel and each group are open, and what is typed in the filter,
// are this page's; every word about a server is the server's.

import { el, reconcile, setHidden, setText } from "../dom.ts";
import type { Keyed, Mounted } from "../dom.ts";
import { matching, shownOpen } from "../tools.ts";
import type { Tool, ToolGroup, Tools } from "../wire.ts";

interface Panel {
  readonly toggle: HTMLElement;
  readonly summary: HTMLElement;
  readonly filter: HTMLInputElement;
  readonly none: HTMLElement;
  readonly list: HTMLElement;
  readonly body: HTMLElement;
  readonly groups: Map<string, Keyed<ToolGroup>>;
  /** The groups whose tools the human asked to see. */
  readonly opened: Set<string>;
  open: boolean;
  tools: Tools | null;
  /** The groups changed while the panel was closed. */
  needsDraw: boolean;
}

function createTool(): Keyed<Tool> {
  const name = el("span", { class: "tool-name mono" });
  const mark = el("span", { class: "tool-mark" });
  const about = el("span", { class: "tool-about quiet" });
  return {
    node: el("li", { class: "tool" }, el("span", { class: "tool-head" }, name, mark), about),
    patch(tool) {
      setText(name, tool.name);
      // The words are the server's; which mark it is only picks a colour.
      setText(mark, tool.mark?.label ?? "");
      mark.dataset["kind"] = tool.mark?.kind ?? "";
      setText(about, tool.about ?? "");
    },
  };
}

function createGroup(first: ToolGroup, p: Panel): Keyed<ToolGroup> {
  let cur = first;
  const title = el("span", { class: "sec-title" });
  const reached = el("span", { class: "sec-scope mono quiet" });
  const status = el("span", { class: "sec-counts quiet" });
  const head = el("button", { type: "button", class: "sec-head", "aria-expanded": "false" }, el("span", { class: "caret", "aria-hidden": "true" }, "▸"), title, reached, status);
  const empty = el("p", { class: "empty" }, "Nothing found on it yet.");
  const list = el("ul", { class: "tool-list" });
  const body = el("div", { class: "sec-body" }, empty, list);
  const node = el("div", { class: "section tool-group" }, head, body);
  const tools = new Map<string, Keyed<Tool>>();

  head.addEventListener("click", () => {
    if (!p.opened.delete(cur.key)) p.opened.add(cur.key);
    draw(p);
  });

  return {
    node,
    patch(group) {
      cur = group;
      const open = shownOpen(p.opened, group.key, p.filter.value);
      node.dataset["open"] = String(open);
      node.dataset["on"] = String(group.on);
      head.setAttribute("aria-expanded", String(open));
      setText(title, group.title);
      setText(reached, group.reached);
      setText(status, group.status);
      setHidden(body, !open);
      if (!open) return;
      setHidden(empty, group.tools.length > 0);
      reconcile(list, tools, group.tools, (t) => t.name, createTool);
    },
  };
}

function draw(p: Panel): void {
  p.needsDraw = false;
  if (p.tools === null) return;
  const shown = matching(p.tools.groups, p.filter.value);
  setHidden(p.none, shown.length > 0);
  reconcile(p.list, p.groups, shown, (g) => g.key, (g) => createGroup(g, p));
}

/** Draw now if the panel is open; otherwise draw when it next opens. */
function drawOrDefer(p: Panel): void {
  if (p.open) draw(p);
  else p.needsDraw = true;
}

function onToggle(p: Panel): void {
  p.open = !p.open;
  p.toggle.setAttribute("aria-expanded", String(p.open));
  p.body.hidden = !p.open;
  if (p.open && p.needsDraw) draw(p);
}

export function mount(root: HTMLElement): Mounted<Tools | null> {
  const summary = el("span", { class: "tools-summary quiet" });
  const toggle = el("button", { type: "button", class: "tools-toggle", "aria-expanded": "false", "aria-controls": "tools-body" }, el("span", { class: "caret", "aria-hidden": "true" }, "▸"), el("span", { class: "panel-title" }, "Tools"), summary);
  const filter = el("input", { type: "text", class: "input tools-filter", placeholder: "Filter", "aria-label": "Filter tools and servers" });
  const none = el("p", { class: "empty" }, "No tool or server matches.");
  const list = el("div", { class: "sections" });
  const body = el("div", { class: "tools-body", id: "tools-body" }, filter, none, list);
  body.hidden = true;
  none.hidden = true;
  root.appendChild(el("section", { class: "panel tools", "aria-label": "Tools" }, toggle, body));

  const p: Panel = { toggle, summary, filter, none, list, body, groups: new Map(), opened: new Set(), open: false, tools: null, needsDraw: true };
  toggle.addEventListener("click", () => onToggle(p));
  filter.addEventListener("input", () => drawOrDefer(p));

  return {
    update(next) {
      if (next === null) return;
      p.tools = next;
      setText(summary, next.summary);
      drawOrDefer(p);
    },
  };
}
