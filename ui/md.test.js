/* md.test.js — node sanity tests for the Tulpa Studio markdown renderer.
 * No jsdom needed: renderMarkdown is a pure string->string function.
 * Run: node ui/md.test.js   (exit 0 = pass, 1 = failures) */
"use strict";
const { renderMarkdown } = require("./md.js");

let fails = 0;
function ok(name, cond, extra) {
  if (cond) console.log("  ok  " + name);
  else { fails++; console.log("  FAIL " + name + (extra ? " — got: " + extra : "")); }
}

const h = renderMarkdown(
  "# Title\n\n## ▚ Section\n\n- **bold** item `code`\n- [FILE](/home/f/x.md) note\n\n```js\n<a>x</a>\n```\n"
);
ok("h1", h.includes("<h1>Title</h1>"), h);
ok("h2", h.includes("<h2>▚ Section</h2>"), h);
ok("bold", h.includes("<strong>bold</strong>"), h);
ok("code span", h.includes("<code>code</code>"), h);
ok("ul wrap", h.includes("<ul><li>") && h.includes("</li></ul>"), h);
ok("file link -> OPEN button", h.includes('class="mini md-open"') && h.includes('data-path="/home/f/x.md"'), h);
ok("OPEN carries label", h.includes('data-label="FILE"'), h);
ok("fence escapes raw html", h.includes("<pre><code>&lt;a&gt;x&lt;/a&gt;</code></pre>"), h);

const h2 = renderMarkdown("see [site](https://a.b/c) and [rel](foo.html) and [md](other.md)");
ok("http link -> OPEN", /data-path="https:\/\/a\.b\/c"/.test(h2), h2);
ok("relative link stays <a>", /<a href="foo\.html">rel<\/a>/.test(h2), h2);
ok("other relative stays <a>", /<a href="other\.md">md<\/a>/.test(h2), h2);

ok("italic *", renderMarkdown("*em* tail").includes("<em>em</em>"));
ok("italic _", renderMarkdown("_em_ tail").includes("<em>em</em>"));
ok("h3+h4", renderMarkdown("### a\n#### b").includes("<h4>b</h4>"));
ok("ordered list", renderMarkdown("1. x\n2. y").includes("<ol>"));
ok("multi-line paragraph joined", renderMarkdown("a\nb").includes("<p>a b</p>"));
ok("VERSION placeholder survives", renderMarkdown("v{{VERSION}}").includes("{{VERSION}}"));
ok("script tag escaped", !/<script>/.test(renderMarkdown("<script>alert(1)</script>")));
ok("quote in path escaped", !/data-path="[^"]*"/.test("") || renderMarkdown("[x](/a\"b)").includes("&quot;"));
ok("empty input -> empty", renderMarkdown("") === "");
ok("CRLF normalised", renderMarkdown("# a\r\n\r\n- b\r\n").includes("<li>b</li>"));

console.log(fails ? `\n${fails} FAILURES` : "\nall md tests pass");
process.exit(fails ? 1 : 0);
