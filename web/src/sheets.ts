/** The cells of an Excel workbook, as text. */

import { Budget, MOST_COLUMNS, MOST_ROWS } from "./blocks.js";
import { xmlTokens, type OpenTag } from "./xml.js";

type Attributes = ReadonlyMap<string, string>;

const LETTERS: number = 26;
const LETTER_A: number = 65;
/** Built-in number formats that show a date or a time (ECMA-376, part 1, 18.8.30). */
const DATE_FORMATS: ReadonlySet<number> = new Set([14, 15, 16, 17, 18, 19, 20, 21, 22, 45, 46, 47]);
/** A format of one's own is a date when it holds day, month, year or hour letters. */
const DATE_LETTERS: RegExp = /[dmyhs]/iu;
const MOST_FORMAT_LENGTH: number = 255;
const LITERAL_TEXT: RegExp = /"[^"]*"|\[[^\]]*\]|\\./gu;
const MILLISECONDS_PER_DAY: number = 86_400_000;
/** Day 0 of the dates Excel counts. */
const FIRST_DAY: number = Date.UTC(1899, 11, 30);
/** Day 0 of the workbooks that count from 1904, as old ones from a Mac do. */
const FIRST_DAY_1904: number = Date.UTC(1904, 0, 1);
const LAST_DAY: number = 2_958_465;

export interface Workbook {
  readonly strings: readonly string[];
  /** For each cell style, whether it shows a date. */
  readonly dateStyles: readonly boolean[];
  readonly countsFrom1904: boolean;
}

/** 0 for "A1", 27 for "AB7". */
export function columnOf(reference: string): number {
  let column: number = 0;
  for (const letter of /^[A-Z]{1,3}/u.exec(reference)?.[0] ?? "A") {
    column = column * LETTERS + letter.charCodeAt(0) - LETTER_A + 1;
  }
  return column - 1;
}

/** The shared strings, by number. The pronunciation of Japanese text, in `rPh`, is left out. */
export function sharedStrings(xml: string): string[] {
  const strings: string[] = [];
  let text: string = "";
  let isText: boolean = false;
  let isSpoken: boolean = false;
  for (const token of xmlTokens(xml)) {
    if (token.kind === "text") {
      if (isText && !isSpoken) text += token.text;
      continue;
    }
    if (token.name === "t") isText = token.kind === "open";
    if (token.name === "rPh") isSpoken = token.kind === "open";
    if (token.name !== "si") continue;
    if (token.kind === "close") strings.push(text);
    text = "";
  }
  return strings;
}

function isDateCode(code: string): boolean {
  return DATE_LETTERS.test(code.slice(0, MOST_FORMAT_LENGTH).replace(LITERAL_TEXT, ""));
}

export function dateStyles(xml: string): boolean[] {
  const dates: Set<number> = new Set<number>(DATE_FORMATS);
  const styles: boolean[] = [];
  let isCellStyles: boolean = false;
  for (const token of xmlTokens(xml)) {
    if (token.kind === "text") continue;
    if (token.name === "cellXfs") isCellStyles = token.kind === "open";
    if (token.kind === "close") continue;
    const format: number = Number(token.attributes.get("numFmtId") ?? 0);
    if (token.name === "numFmt" && isDateCode(token.attributes.get("formatCode") ?? "")) {
      dates.add(format);
    }
    if (token.name === "xf" && isCellStyles) styles.push(dates.has(format));
  }
  return styles;
}

/** "2026-12-26", with the time when there is one. */
export function dateText(days: number, countsFrom1904: boolean): string {
  const start: number = countsFrom1904 ? FIRST_DAY_1904 : FIRST_DAY;
  const text: string = new Date(start + Math.round(days * MILLISECONDS_PER_DAY)).toISOString();
  const [date, time]: [string, string] = [text.slice(0, 10), text.slice(11, 16)];
  if (days < 1) return time;
  return Number.isInteger(days) ? date : `${date} ${time}`;
}

function cellText(value: string, attributes: Attributes, workbook: Workbook): string {
  const type: string = attributes.get("t") ?? "n";
  if (type === "s") return workbook.strings[Number(value)] ?? "";
  if (type === "b") return value === "1" ? "TRUE" : "FALSE";
  const number: number = Number(value);
  const isDate: boolean = workbook.dateStyles[Number(attributes.get("s") ?? 0)] ?? false;
  if (type !== "n" || value === "" || !isDate || !(number >= 0 && number <= LAST_DAY)) return value;
  return dateText(number, workbook.countsFrom1904);
}

/** The first rows and columns of a sheet. Empty rows between two filled ones are kept as one. */
export function sheetRows(
  xml: string,
  workbook: Workbook,
  budget: Budget = new Budget(),
): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let cell: OpenTag | null = null;
  let value: string = "";
  let isValue: boolean = false;
  for (const token of xmlTokens(xml)) {
    if (token.kind === "text") {
      if (isValue) value += token.text;
      continue;
    }
    const isOpen: boolean = token.kind === "open";
    if (token.name === "v" || token.name === "t") isValue = isOpen;
    if (token.name === "c") {
      if (token.kind === "open") cell = token;
      else if (cell !== null)
        placeCell(row, cell, cellText(value, cell.attributes, workbook), budget);
      value = "";
    }
    if (token.name === "row" && !isOpen) {
      budget.take("");
      rows.push(row);
      row = [];
      if (rows.length < MOST_ROWS && !budget.isSpent) continue;
      budget.noteCut();
      break;
    }
  }
  return rows;
}

function placeCell(row: string[], cell: OpenTag, text: string, budget: Budget): void {
  const reference: string | undefined = cell.attributes.get("r");
  const column: number = reference === undefined ? row.length : columnOf(reference);
  if (column >= MOST_COLUMNS) budget.noteCut();
  if (column < row.length || column >= MOST_COLUMNS) return;
  while (row.length < column) row.push(budget.take(""));
  row.push(budget.take(text));
}
