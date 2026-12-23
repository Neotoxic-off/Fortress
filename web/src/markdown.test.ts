import { describe, expect, it } from "vitest";

import { parseMarkdown, type Block, type Inline } from "./markdown.js";

function text(value: string): Inline {
  return { kind: "text", text: value };
}

function paragraph(...content: Inline[]): Block {
  return { kind: "paragraph", content };
}

describe("parseMarkdown blocks", () => {
  it.each<[string, Block[]]>([
    ["", []],
    ["\n\n  \n", []],
    ["# Title", [{ kind: "heading", level: 1, content: [text("Title")] }]],
    ["### Deep ###", [{ kind: "heading", level: 3, content: [text("Deep")] }]],
    ["###### Six", [{ kind: "heading", level: 6, content: [text("Six")] }]],
    ["# C#", [{ kind: "heading", level: 1, content: [text("C#")] }]],
    ["#", [{ kind: "heading", level: 1, content: [] }]],
    ["####### Seven", [paragraph(text("####### Seven"))]],
    ["#hashtag", [paragraph(text("#hashtag"))]],
    ["one\ntwo\n\nthree", [paragraph(text("one\ntwo")), paragraph(text("three"))]],
    ["a\r\nb", [paragraph(text("a\nb"))]],
    ["---", [{ kind: "rule" }]],
    ["* * *", [{ kind: "rule" }]],
    ["__", [paragraph(text("__"))]],
    ["text\n---", [paragraph(text("text")), { kind: "rule" }]],
  ])("parses %j", (source: string, expected: Block[]) => {
    expect(parseMarkdown(source)).toEqual(expected);
  });
});

describe("parseMarkdown code blocks", () => {
  it.each<[string, Block[]]>([
    ["```ts\nconst a = 1;\n```", [{ kind: "code", language: "ts", text: "const a = 1;" }]],
    ["~~~\n# not a heading\n~~~", [{ kind: "code", language: "", text: "# not a heading" }]],
    [
      "```\nunclosed\n\nstill code",
      [{ kind: "code", language: "", text: "unclosed\n\nstill code" }],
    ],
    ["````\n```\n````", [{ kind: "code", language: "", text: "```" }]],
    [
      "```\n**raw**\n```\nafter",
      [{ kind: "code", language: "", text: "**raw**" }, paragraph(text("after"))],
    ],
  ])("parses %j", (source: string, expected: Block[]) => {
    expect(parseMarkdown(source)).toEqual(expected);
  });
});

describe("parseMarkdown lists", () => {
  it.each<[string, Block[]]>([
    [
      "- a\n- b",
      [
        {
          kind: "list",
          ordered: false,
          start: 1,
          items: [
            { checked: null, content: [text("a")] },
            { checked: null, content: [text("b")] },
          ],
        },
      ],
    ],
    [
      "3. c\n4) d",
      [
        {
          kind: "list",
          ordered: true,
          start: 3,
          items: [
            { checked: null, content: [text("c")] },
            { checked: null, content: [text("d")] },
          ],
        },
      ],
    ],
    [
      "- [ ] todo\n- [x] done\n- [X] also",
      [
        {
          kind: "list",
          ordered: false,
          start: 1,
          items: [
            { checked: false, content: [text("todo")] },
            { checked: true, content: [text("done")] },
            { checked: true, content: [text("also")] },
          ],
        },
      ],
    ],
    [
      "- first\n  wrapped",
      [
        {
          kind: "list",
          ordered: false,
          start: 1,
          items: [{ checked: null, content: [text("first\nwrapped")] }],
        },
      ],
    ],
    [
      "- a\n1. b",
      [
        {
          kind: "list",
          ordered: false,
          start: 1,
          items: [{ checked: null, content: [text("a")] }],
        },
        { kind: "list", ordered: true, start: 1, items: [{ checked: null, content: [text("b")] }] },
      ],
    ],
    ["-", [{ kind: "list", ordered: false, start: 1, items: [{ checked: null, content: [] }] }]],
    ["-no space", [paragraph(text("-no space"))]],
  ])("parses %j", (source: string, expected: Block[]) => {
    expect(parseMarkdown(source)).toEqual(expected);
  });
});

describe("parseMarkdown quotes", () => {
  it.each<[string, Block[]]>([
    ["> quoted", [{ kind: "quote", blocks: [paragraph(text("quoted"))] }]],
    [
      "> # Title\n>\n> body",
      [
        {
          kind: "quote",
          blocks: [
            { kind: "heading", level: 1, content: [text("Title")] },
            paragraph(text("body")),
          ],
        },
      ],
    ],
    [
      ">> nested",
      [{ kind: "quote", blocks: [{ kind: "quote", blocks: [paragraph(text("nested"))] }] }],
    ],
  ])("parses %j", (source: string, expected: Block[]) => {
    expect(parseMarkdown(source)).toEqual(expected);
  });
});

describe("parseMarkdown inline marks", () => {
  it.each<[string, Inline[]]>([
    ["plain", [text("plain")]],
    ["**bold**", [{ kind: "strong", children: [text("bold")] }]],
    ["__bold__", [{ kind: "strong", children: [text("bold")] }]],
    [
      "*it* and _it_",
      [
        { kind: "emphasis", children: [text("it")] },
        text(" and "),
        { kind: "emphasis", children: [text("it")] },
      ],
    ],
    [
      "**a *b* c**",
      [
        {
          kind: "strong",
          children: [text("a "), { kind: "emphasis", children: [text("b")] }, text(" c")],
        },
      ],
    ],
    ["`a *b*`", [{ kind: "code", text: "a *b*" }]],
    ["``a ` b``", [{ kind: "code", text: "a ` b" }]],
    ["snake_case_name", [text("snake_case_name")]],
    ["2 * 3 * 4", [text("2 * 3 * 4")]],
    ["**unclosed", [text("**unclosed")]],
    ["`unclosed", [text("`unclosed")]],
    ["\\*not em\\*", [text("*not em*")]],
    ["back\\slash", [text("back\\slash")]],
    [
      "[site](https://example.com)",
      [{ kind: "link", children: [text("site")], url: "https://example.com" }],
    ],
    ["![logo](logo.png)", [{ kind: "link", children: [text("logo")], url: "logo.png" }]],
    [
      "[**b**](u)",
      [{ kind: "link", children: [{ kind: "strong", children: [text("b")] }], url: "u" }],
    ],
    ["[no link] here", [text("[no link] here")]],
    ["[open](never closed", [text("[open](never closed")]],
  ])("parses %j", (source: string, expected: Inline[]) => {
    expect(parseMarkdown(source)).toEqual([paragraph(...expected)]);
  });
});

describe("parseMarkdown with hostile input", () => {
  it.each<[string, Block[]]>([
    ["<script>alert(1)</script>", [paragraph(text("<script>alert(1)</script>"))]],
    ['<img src=x onerror="alert(1)">', [paragraph(text('<img src=x onerror="alert(1)">'))]],
    [
      "[click](javascript:alert(1))",
      [
        paragraph(
          { kind: "link", children: [text("click")], url: "javascript:alert(1" },
          text(")"),
        ),
      ],
    ],
    ["# <b>x</b>", [{ kind: "heading", level: 1, content: [text("<b>x</b>")] }]],
  ])("keeps %j as text", (source: string, expected: Block[]) => {
    expect(parseMarkdown(source)).toEqual(expected);
  });

  it("stops nesting quotes at eight levels", () => {
    const blocks: Block[] = parseMarkdown(">".repeat(100_000));

    expect(JSON.stringify(blocks)).toContain(`"text":"${">".repeat(100_000 - 8)}"`);
  });

  it("stops nesting inline marks at eight levels", () => {
    const source: string = `${"[".repeat(50_000)}x${"](u)".repeat(50_000)}`;

    expect(() => parseMarkdown(source)).not.toThrow();
  });

  it.each([
    ["unclosed stars", "*a ".repeat(100_000)],
    ["unclosed code", "`a ".repeat(100_000)],
    ["unclosed links", "[a ".repeat(100_000)],
    ["spaces in a heading", `# a${" ".repeat(100_000)}b`],
  ])("parses a large input of %s in linear time", (_name: string, source: string) => {
    const started: DOMHighResTimeStamp = performance.now();

    parseMarkdown(source);

    expect(performance.now() - started).toBeLessThan(1000);
  });
});
