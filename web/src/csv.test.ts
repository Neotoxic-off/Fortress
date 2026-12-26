import { describe, expect, it } from "vitest";
import { MOST_COLUMNS, MOST_ROWS } from "./blocks.js";
import { parseCsv, separatorOf } from "./csv.js";

describe("separatorOf", () => {
  it.each([
    ["a,b,c\n1;2", ","],
    ["a;b;c", ";"],
    ["a\tb", "\t"],
    ['"a,b,c";d', ";"],
    ["", ","],
  ])("%j uses %j", (text: string, expected: string) => {
    expect(separatorOf(text)).toBe(expected);
  });
});

describe("parseCsv", () => {
  it("reads quoted separators, quotes and line ends", () => {
    expect(parseCsv('\ufeffa,"b, ""c""\nd"\r\n\r\n1,2')).toEqual([
      ["a", 'b, "c"\nd'],
      ["1", "2"],
    ]);
  });

  it("keeps the first rows and columns only", () => {
    const rows: string[][] = parseCsv(`${"x,".repeat(MOST_COLUMNS + 9)}\n`.repeat(MOST_ROWS + 9));
    expect([rows.length, rows[0]?.length]).toEqual([MOST_ROWS, MOST_COLUMNS]);
  });

  it("reads an empty file as no rows", () => {
    expect(parseCsv("")).toEqual([]);
  });
});
