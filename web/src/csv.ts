import { Budget, MOST_COLUMNS, MOST_ROWS } from "./blocks.js";

const SEPARATORS: readonly string[] = [",", ";", "\t", "|"];

/** The separator the first line uses most, outside quotes: French spreadsheets write ";". */
export function separatorOf(text: string): string {
  const [line = ""]: string[] = text.replace(/"[^"]*"/gu, "").split(/\r?\n/u, 1);
  const counts: number[] = SEPARATORS.map((separator: string) => line.split(separator).length);
  return SEPARATORS[counts.indexOf(Math.max(...counts))] ?? ",";
}

/** The first rows and columns of `text`: a quoted field may hold separators, quotes and lines. */
export function parseCsv(text: string, budget: Budget = new Budget()): string[][] {
  const source: string = text.replace(/^\ufeff/u, "");
  const separator: string = separatorOf(source);
  const rows: string[][] = [];
  let row: string[] = [];
  let field: string = "";
  let isQuoted: boolean = false;
  const endField = (): void => {
    if (row.length < MOST_COLUMNS) row.push(budget.take(field));
    else budget.noteCut();
    field = "";
  };
  const endRow = (): void => {
    endField();
    if (row.some((value: string) => value !== "")) rows.push(row);
    row = [];
  };
  const isFull = (): boolean => rows.length >= MOST_ROWS || budget.isSpent;
  let index: number = 0;
  for (; index < source.length && !isFull(); index += 1) {
    const at: string = source.charAt(index);
    if (isQuoted) {
      if (at !== '"') field += at;
      else if (source.charAt(index + 1) === '"') {
        field += '"';
        index += 1;
      } else isQuoted = false;
    } else if (at === '"' && field === "") isQuoted = true;
    else if (at === separator) endField();
    else if (at === "\n") endRow();
    else if (at !== "\r") field += at;
  }
  if (index < source.length) budget.noteCut();
  if (rows.length < MOST_ROWS && (field !== "" || row.length > 0)) endRow();
  return rows;
}
