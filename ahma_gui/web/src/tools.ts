// The Tools panel's rules, apart from the DOM: which groups and tools the
// filter leaves, and whether a group shows its tools. What a group is called,
// whether it is on and what it says of itself are the server's (wire.ts).

import type { ToolGroup } from "./wire.ts";

function has(text: string | null, needle: string): boolean {
  return text !== null && text.toLowerCase().includes(needle);
}

/**
 * The groups left by what is typed in the filter. A group whose own name has
 * the text keeps every tool; any other keeps the tools whose name,
 * description or mark has it, and is left out when none does. With nothing typed the
 * same array comes back.
 */
export function matching(groups: ToolGroup[], typed: string): ToolGroup[] {
  const needle = typed.trim().toLowerCase();
  if (needle === "") return groups;
  const out: ToolGroup[] = [];
  for (const group of groups) {
    if (has(group.title, needle)) {
      out.push(group);
      continue;
    }
    const tools = group.tools.filter((t) => has(t.name, needle) || has(t.about, needle) || has(t.mark?.label ?? null, needle));
    if (tools.length > 0) out.push({ ...group, tools });
  }
  return out;
}

/**
 * Whether a group shows its tools: when it was opened, and always while
 * something is typed in the filter, since a match inside a closed group would
 * not be seen.
 */
export function shownOpen(opened: ReadonlySet<string>, key: string, typed: string): boolean {
  return typed.trim() !== "" || opened.has(key);
}
