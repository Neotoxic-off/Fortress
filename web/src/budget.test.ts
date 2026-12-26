import { describe, expect, it } from "vitest";
import { sourceFrom, zipOf } from "./archive.fixture.js";
import { type Block, Budget } from "./blocks.js";
import { parseCsv } from "./csv.js";
import { readDocument } from "./office.js";

const MOST_CELLS: number = 50_000;

function cellCount(blocks: readonly Block[]): number {
  return blocks
    .flatMap((block: Block) => (block.kind === "table" ? block.rows : []))
    .reduce((total: number, row: readonly string[]) => total + row.length, 0);
}

function characterCount(blocks: readonly Block[]): number {
  return JSON.stringify(blocks).length;
}

async function read(files: Readonly<Record<string, string>>, budget: Budget): Promise<Block[]> {
  return readDocument(sourceFrom(await zipOf(files)), budget);
}

describe("Budget", () => {
  it("is not cut by a small document", async () => {
    const budget: Budget = new Budget();
    await read({ "word/document.xml": "<p><t>One</t></p>" }, budget);
    expect(budget.wasCut).toBe(false);
  });

  it("stops the repeated cells of many tables", async () => {
    const row: string = `<table-row><table-cell table:number-columns-repeated="50">x</table-cell></table-row>`;
    const table: string = `<table>${row.repeat(1000)}</table>`;
    const budget: Budget = new Budget();
    const blocks: Block[] = await read({ "content.xml": table.repeat(5) }, budget);
    expect(cellCount(blocks)).toBeLessThanOrEqual(MOST_CELLS);
    expect(budget.wasCut).toBe(true);
  });

  it("stops one long text repeated in every cell of a workbook", async () => {
    const cells: string = `<c t="s"><v>0</v></c>`.repeat(50);
    const files: Record<string, string> = {
      "xl/workbook.xml": `<sheets><sheet name="One" r:id="r1"/></sheets>`,
      "xl/_rels/workbook.xml.rels": `<Relationship Id="r1" Target="one.xml"/>`,
      "xl/sharedStrings.xml": `<si><t>${"long ".repeat(100_000)}</t></si>`,
      "xl/one.xml": `<row>${cells}</row>`.repeat(500),
    };
    const budget: Budget = new Budget();
    expect(characterCount(await read(files, budget))).toBeLessThan(1_100_000);
    expect(budget.wasCut).toBe(true);
  });

  it("keeps the start of a table that never ends", async () => {
    const xml: string = "<tbl><tr><tc><p><t>A</t></p></tc>";
    expect(await read({ "word/document.xml": xml }, new Budget())).toEqual([
      { kind: "table", rows: [["A"]] },
    ]);
  });

  it("says when rows of a table are left out", () => {
    const [whole, cut]: [Budget, Budget] = [new Budget(), new Budget()];
    parseCsv("a,b\n1,2\n", whole);
    parseCsv("a,b\n".repeat(1001), cut);
    expect([whole.wasCut, cut.wasCut]).toEqual([false, true]);
  });

  it("reads a long cell full of paragraphs in one pass", async () => {
    const paragraphs: string = "<p><t> </t></p>".repeat(200_000);
    const xml: string = `<tbl><tr><tc>${paragraphs}</tc></tr></tbl>`;
    // Read again at each paragraph, it would outlast the time a test gets.
    expect(await read({ "word/document.xml": xml }, new Budget())).toEqual([]);
  });
});
