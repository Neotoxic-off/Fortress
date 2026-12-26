import { describe, expect, it } from "vitest";
import { decodeEntities, xmlTokens, type XmlToken } from "./xml.js";

function textOf(source: string): string {
  return Array.from(xmlTokens(source), (token: XmlToken) =>
    token.kind === "text" ? token.text : "",
  ).join("");
}

describe("decodeEntities", () => {
  it.each([
    ["a &amp; b &lt;c&gt;", "a & b <c>"],
    ["&#233;&#xE9;", "éé"],
    ["&unknown; &", "&unknown; &"],
    ["&#x110000;", ""],
  ])("reads %j", (text: string, expected: string) => {
    expect(decodeEntities(text)).toBe(expected);
  });
});

describe("xmlTokens", () => {
  it("gives tags without their prefix and attributes with it", () => {
    const [open, close]: XmlToken[] = [...xmlTokens(`<w:pStyle w:val="a > b"/>`)];
    expect(open).toEqual({
      kind: "open",
      name: "pStyle",
      attributes: new Map([["w:val", "a > b"]]),
    });
    expect(close).toEqual({ kind: "close", name: "pStyle" });
  });

  it("skips comments and declarations, and reads CDATA as text", () => {
    expect(textOf("<?xml?><!DOCTYPE a><!-- <b> --><a>x<![CDATA[<y>]]></a>")).toBe("x<y>");
  });

  it("does not expand entities a document defines", () => {
    expect(textOf(`<!DOCTYPE a [<!ENTITY b "secret">]><a>&b;</a>`)).not.toContain("secret</a>");
  });

  it.each(["<", "<a", '<a b="', "<!--", "<![CDATA[", "</", "<>", "&#"])(
    "stops at the end of %j",
    (source: string) => {
      expect(() => [...xmlTokens(source)]).not.toThrow();
    },
  );

  it("reads a tag of a million letters quickly", () => {
    const started: number = performance.now();
    expect([...xmlTokens(`<a ${"b".repeat(1_000_000)}>`)]).toHaveLength(1);
    expect(performance.now() - started).toBeLessThan(2000);
  });
});
