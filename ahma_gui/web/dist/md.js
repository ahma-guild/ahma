// A reply arrives already parsed into blocks and spans; this builds nodes from
// that tree. Every string goes in as text. Links are inert: the text and the
// full destination are shown, and nothing is ever an <a>.
import { el } from "./dom.js";
/** Deeper nesting than a person writes is not rendered. */
const MAX_DEPTH = 16;
export function renderSpans(spans) {
    return spans.map((span) => {
        const node = renderSpan(span);
        // Struck-out text is text the writer took back; shown plain it would
        // read as the opposite.
        return span.strike === true ? el("s", { class: "md-strike" }, node) : node;
    });
}
function renderSpan(span) {
    switch (span.t) {
        case "text": {
            let node = document.createTextNode(span.s);
            if (span.strong === true)
                node = el("strong", {}, node);
            if (span.em === true)
                node = el("em", {}, node);
            return node;
        }
        case "code":
            return el("code", { class: "md-code" }, span.s);
        case "link":
            return el("span", { class: "md-link" }, el("span", { class: "md-link-text" }, span.s), el("span", { class: "md-href" }, ` (${span.href})`));
        default:
            return document.createTextNode("");
    }
}
export function renderBlocks(blocks, depth = 0) {
    if (depth > MAX_DEPTH)
        return [el("div", { class: "md-unknown" }, "…")];
    return blocks.map((block) => {
        switch (block.t) {
            case "para":
                return el("p", { class: "md-p" }, ...renderSpans(block.spans));
            case "heading": {
                const level = Math.min(6, Math.max(1, Math.trunc(block.level) || 1));
                return el("div", { class: `md-h md-h${level}`, role: "heading", "aria-level": level }, ...renderSpans(block.spans));
            }
            case "code": {
                const pre = el("pre", { class: "md-pre" }, el("code", {}, block.text));
                if (block.lang === null || block.lang === "")
                    return pre;
                return el("div", { class: "md-fence" }, el("div", { class: "md-lang" }, block.lang), pre);
            }
            case "list": {
                const list = el(block.ordered ? "ol" : "ul", { class: "md-list" });
                if (block.ordered && block.start !== null)
                    list.start = block.start;
                for (const item of block.items) {
                    list.appendChild(el("li", {}, ...renderBlocks(item, depth + 1)));
                }
                return list;
            }
            case "quote":
                return el("blockquote", { class: "md-quote" }, ...renderBlocks(block.blocks, depth + 1));
            case "table": {
                // The class is one of two fixed names; anything else the server
                // might send for a column is no class at all.
                const cell = (tag, spans, column) => {
                    const align = block.align[column];
                    const side = align === "right" || align === "center" ? `md-${align}` : undefined;
                    return el(tag, { class: side }, ...renderSpans(spans));
                };
                const head = el("tr", {}, ...block.head.map((spans, i) => cell("th", spans, i)));
                const rows = block.rows.map((row) => el("tr", {}, ...row.map((spans, i) => cell("td", spans, i))));
                // A wide table scrolls inside its own box, never the conversation.
                return el("div", { class: "md-table-box" }, el("table", { class: "md-table" }, el("thead", {}, head), el("tbody", {}, ...rows)));
            }
            case "rule":
                return el("hr", { class: "md-rule" });
            default:
                return el("div", { class: "md-unknown" }, "(content this page cannot show)");
        }
    });
}
