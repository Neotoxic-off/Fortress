import { describe, expect, it } from "vitest";
import { sourceFrom, zipOf } from "./archive.fixture.js";
import type { Block } from "./blocks.js";
import { readDocument, resolvePath } from "./office.js";

const RELATIONS: string = `<Relationships><Relationship Id="r1" Target="part/one.xml"/></Relationships>`;

async function read(files: Readonly<Record<string, string>>): Promise<Block[]> {
  return readDocument(sourceFrom(await zipOf(files)));
}

describe("resolvePath", () => {
  it.each([
    ["ppt", "slides/1.xml", "ppt/slides/1.xml"],
    ["a/b", "../c.xml", "a/c.xml"],
    ["a", "/c.xml", "c.xml"],
    ["", "c.xml", "c.xml"],
  ])("in %j, %j is %j", (folder: string, target: string, expected: string) => {
    expect(resolvePath(folder, target)).toBe(expected);
  });
});

describe("readDocument", () => {
  it("reads headings, paragraphs and tables of a Word document", async () => {
    const xml: string = `<w:body>
      <w:p><w:pPr><w:pStyle w:val="Titre2"/></w:pPr><w:r><w:t>Plan</w:t></w:r></w:p>
      <w:p><w:r><w:t>One</w:t><w:tab/><w:t>two</w:t></w:r></w:p>
      <w:tbl><w:tr><w:tc><w:p><w:r><w:t>A</w:t></w:r></w:p></w:tc>
      <w:tc><w:p><w:r><w:t>B</w:t></w:r></w:p></w:tc></w:tr></w:tbl></w:body>`;
    expect(await read({ "word/document.xml": xml })).toEqual([
      { kind: "heading", level: 2, text: "Plan" },
      { kind: "paragraph", text: "One\ttwo" },
      { kind: "table", rows: [["A", "B"]] },
    ]);
  });

  it("reads slides in the order of the presentation, with their titles", async () => {
    const blocks: Block[] = await read({
      "ppt/presentation.xml": `<p:sldId r:id="r1"/>`,
      "ppt/_rels/presentation.xml.rels": RELATIONS,
      "ppt/part/one.xml": `<p:sp><p:ph type="title"/><a:p><a:r><a:t>Hello</a:t></a:r></a:p></p:sp>
        <a:p><a:t>World</a:t></a:p>`,
    });
    expect(blocks).toEqual([
      { kind: "heading", level: 1, text: "Slide 1" },
      { kind: "heading", level: 2, text: "Hello" },
      { kind: "paragraph", text: "World" },
    ]);
  });

  it("reads the cells of a workbook in their columns, with dates as dates", async () => {
    const blocks: Block[] = await read({
      "xl/workbook.xml": `<sheet name="Budget" r:id="r1"/>`,
      "xl/_rels/workbook.xml.rels": RELATIONS,
      "xl/sharedStrings.xml": `<si><t>Rent</t></si>`,
      "xl/styles.xml": `<cellXfs><xf numFmtId="0"/><xf numFmtId="14"/></cellXfs>`,
      "xl/part/one.xml": `<row><c r="A1" t="s"><v>0</v></c><c r="C1" s="1"><v>45292</v></c>
        <c r="D1" t="b"><v>1</v></c><c r="E1"><f>1+1</f><v>2</v></c></row>`,
    });
    expect(blocks).toEqual([
      { kind: "heading", level: 2, text: "Budget" },
      { kind: "table", rows: [["Rent", "", "2024-01-01", "TRUE", "2"]] },
    ]);
  });

  it("reads an OpenDocument sheet with its repeated empty cells", async () => {
    const xml: string = `<office:automatic-styles><number:text>/</number:text></office:automatic-styles>
      <text:h text:outline-level="1">Totals</text:h>
      <table:table><table:table-row><table:table-cell><text:p>a</text:p></table:table-cell>
      <table:table-cell table:number-columns-repeated="2"/>
      <table:table-cell><text:p>b</text:p></table:table-cell>
      <table:table-cell table:number-columns-repeated="16000"/></table:table-row></table:table>`;
    expect(await read({ "content.xml": xml })).toEqual([
      { kind: "heading", level: 1, text: "Totals" },
      { kind: "table", rows: [["a", "", "", "b"]] },
    ]);
  });

  it("reads the chapters of a book, without their scripts", async () => {
    const blocks: Block[] = await read({
      "META-INF/container.xml": `<rootfile full-path="OPS/book.opf"/>`,
      "OPS/book.opf": `<item id="c1" href="one%20two.html"/><itemref idref="c1"/>`,
      "OPS/one two.html": `<h1>Chapter</h1><script>alert(1)</script><p>Once
        upon a time</p>`,
    });
    expect(blocks).toEqual([
      { kind: "heading", level: 1, text: "Chapter" },
      { kind: "paragraph", text: "Once upon a time" },
    ]);
  });

  it("refuses an archive that is no document", async () => {
    await expect(read({ "a.txt": "x" })).rejects.toThrow("no text");
  });

  it("gives text or an error for a damaged document, and nothing else", async () => {
    const whole: Uint8Array<ArrayBuffer> = await zipOf({
      "word/document.xml": "<w:p><w:t>Hello</w:t></w:p>".repeat(20),
    });
    for (let index: number = 0; index < whole.length; index += 1) {
      const damaged: Uint8Array<ArrayBuffer> = whole.slice();
      damaged[index] = (damaged[index] ?? 0) ^ 0xff;
      const result: unknown = await readDocument(sourceFrom(damaged)).catch(
        (error: unknown) => error,
      );
      expect(Array.isArray(result) || result instanceof Error).toBe(true);
    }
  });
});
