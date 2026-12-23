/* md.js — TULPA STUDIO tiny markdown renderer (v0.3.0 publishable docs).
 *
 * All user-facing guides (HOW TO / WIKI / TECH STACK / CHANGELOG) live as
 * EDITABLE markdown in docs/ at the repo root and are rendered at runtime by
 * this file — no external libs, no framework. It produces an HTML *string*
 * (never touches the DOM), so it is unit-testable under plain node:
 *   node ui/md.test.js
 *
 * Supported syntax (deliberately small):
 *   # .. ####  headings h1-h4
 *   **bold**   *italic*  _italic_  `code span`
 *   ```        fenced code blocks (raw-escaped)
 *   - / * / 1. unordered + ordered lists
 *   [t](u)     links — http(s) URLs and absolute /file/paths render as
 *              [ OPEN ] buttons (class "md-open", data-path/data-label) wired
 *              by main.js to the tauri opener / xdg-open path; anything else
 *              stays a plain <a>. XSS-safe: ALL text is escaped, attributes
 *              included.
 *
 * Exposed as window.TulpaMD (browser) / module.exports (node).
 */
(function (root) {
  "use strict";

  function esc(s) {
    return String(s).replace(/[&<>"']/g, function (c) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c];
    });
  }

  /** inline markdown (bold/italic/code/links) over ONE escaped text line */
  function inline(md) {
    var s = esc(md);
    s = s.replace(/`([^`]+)`/g, "<code>$1</code>");
    s = s.replace(/\*\*([^*]+)\*\*/g, "<strong>$1</strong>");
    s = s.replace(/(^|[^*\w])\*([^*\s][^*]*?)\*(?!\w)/g, "$1<em>$2</em>");
    s = s.replace(/(^|\W)_([^_]+)_(?=\W|$)/g, "$1<em>$2</em>");
    s = s.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, function (_m, label, url) {
      if (/^https?:\/\//i.test(url) || url.charAt(0) === "/") {
        return (
          esc(label) +
          ' <button type="button" class="mini md-open" data-path="' + esc(url) +
          '" data-label="' + esc(label) + '" title="open externally">OPEN</button>'
        );
      }
      return '<a href="' + esc(url) + '">' + esc(label) + "</a>";
    });
    return s;
  }

  /** block markdown -> HTML string */
  function renderMarkdown(md) {
    var out = [];
    var lines = String(md || "").replace(/\r\n?/g, "\n").split("\n");
    var para = [];
    var list = null; // { tag: "ul"|"ol", items: [] }

    function flushPara() {
      if (para.length) { out.push("<p>" + inline(para.join(" ")) + "</p>"); para = []; }
    }
    function flushList() {
      if (list) {
        out.push(
          "<" + list.tag + ">" +
          list.items.map(function (it) { return "<li>" + inline(it) + "</li>"; }).join("") +
          "</" + list.tag + ">"
        );
        list = null;
      }
    }

    for (var i = 0; i < lines.length; i++) {
      var line = lines[i];
      if (/^\s*```/.test(line)) { // fenced code block
        flushPara(); flushList();
        var buf = [];
        i++;
        while (i < lines.length && !/^\s*```/.test(lines[i])) { buf.push(lines[i]); i++; }
        out.push("<pre><code>" + esc(buf.join("\n")) + "</code></pre>");
        continue;
      }
      var h = line.match(/^(#{1,4})\s+(.*)$/);
      if (h) {
        flushPara(); flushList();
        out.push("<h" + h[1].length + ">" + inline(h[2]) + "</h" + h[1].length + ">");
        continue;
      }
      var li = line.match(/^\s*(?:[-*]|\d+[.)])\s+(.*)$/);
      if (li) {
        flushPara();
        var tag = /^\s*\d/.test(line) ? "ol" : "ul";
        if (!list || list.tag !== tag) { flushList(); list = { tag: tag, items: [] }; }
        list.items.push(li[1]);
        continue;
      }
      if (!line.trim()) { flushPara(); flushList(); continue; }
      flushList();
      para.push(line.trim());
    }
    flushPara();
    flushList();
    return out.join("\n");
  }

  var api = { renderMarkdown: renderMarkdown, inline: inline, esc: esc };
  root.TulpaMD = api;
  if (typeof module !== "undefined" && module.exports) module.exports = api;
})(typeof window !== "undefined" ? window : globalThis);
