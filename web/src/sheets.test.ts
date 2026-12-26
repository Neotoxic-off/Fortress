import { describe, expect, it } from "vitest";
import { MOST_ROWS } from "./blocks.js";
import {
  columnOf,
  dateStyles,
  dateText,
  sharedStrings,
  sheetRows,
  type Workbook,
} from "./sheets.js";

const PLAIN: Workbook = { strings: [], dateStyles: [], countsFrom1904: false };

describe("columnOf", () => {
  it.each([
    ["A1", 0],
    ["Z9", 25],
    ["AB7", 27],
  ])("%s is column %i", (reference: string, expected: number) => {
    expect(columnOf(reference)).toBe(expected);
  });
});

describe("dateText", () => {
  it.each([
    [45292, false, "2024-01-01"],
    [45292.5, false, "2024-01-01 12:00"],
    [0.25, false, "06:00"],
    [0, true, "00:00"],
    [1, true, "1904-01-02"],
  ])("%d from 1904 %s is %s", (days: number, from1904: boolean, expected: string) => {
    expect(dateText(days, from1904)).toBe(expected);
  });
});

describe("dateStyles", () => {
  it("knows a custom date, and is not fooled by quoted letters or colours", () => {
    const xml: string = `<numFmt numFmtId="164" formatCode="dd/mm"/>
      <numFmt numFmtId="165" formatCode="[Red]0&quot; days&quot;"/>
      <cellStyleXfs><xf numFmtId="14"/></cellStyleXfs>
      <cellXfs><xf numFmtId="164"/><xf numFmtId="165"/></cellXfs>`;
    expect(dateStyles(xml)).toEqual([true, false]);
  });
});

describe("sharedStrings", () => {
  it("joins the runs of a string and leaves its pronunciation out", () => {
    const xml: string = `<si><r><t>a</t></r><r><t>b</t></r><rPh><t>no</t></rPh></si><si/>`;
    expect(sharedStrings(xml)).toEqual(["ab", ""]);
  });
});

describe("sheetRows", () => {
  it("stops after the most rows shown", () => {
    const xml: string = `<row><c><v>1</v></c></row>`.repeat(MOST_ROWS + 5);
    expect(sheetRows(xml, PLAIN)).toHaveLength(MOST_ROWS);
  });

  it("leaves out a cell placed too far or back in the row", () => {
    const xml: string = `<row><c r="B1"><v>1</v></c><c r="A1"><v>2</v></c><c r="ZZZ1"><v>3</v></c></row>`;
    expect(sheetRows(xml, PLAIN)).toEqual([["", "1"]]);
  });
});
