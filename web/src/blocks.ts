/** The text of a word processor, slides or book page as headings, paragraphs and tables. */

import type { OpenTag, XmlToken } from "./xml.js";

export interface Heading {
  readonly kind: "heading";
  readonly level: number;
  readonly text: string;
}

export interface Paragraph {
  readonly kind: "paragraph";
  readonly text: string;
}

export interface Table {
  readonly kind: "table";
  readonly rows: readonly (readonly string[])[];
}

export type Block = Heading | Paragraph | Table;

/** How one format names the parts of its text. */
export interface Dialect {
  readonly paragraphs: ReadonlySet<string>;
  readonly table: string;
  readonly row: string;
  readonly cells: ReadonlySet<string>;
  /** The attribute that says how many times a cell comes in a row. */
  readonly repeats: string | null;
  /** The elements whose text is shown; null for any but the `ignored` ones. */
  readonly textIn: string | null;
  readonly ignored: ReadonlySet<string>;
  /** What an element adds to the text, such as a tab. */
  readonly marks: ReadonlyMap<string, string>;
  /** The heading level `tag` gives to its paragraph; null for none. */
  headingLevel(tag: OpenTag): number | null;
}

/** Past these, a preview is cut: it stays quick whatever the file holds. */
export const MOST_BLOCKS: number = 3000;
export const MOST_ROWS: number = 1000;
export const MOST_COLUMNS: number = 50;

/** All the cells, rows and paragraphs of one preview, and all their characters. */
const MOST_PIECES: number = 50_000;
const MOST_CHARACTERS: number = 1_000_000;

/** What one preview may still show: a small file can expand to millions of cells. */
export class Budget {
  private pieces: number = MOST_PIECES;
  private characters: number = MOST_CHARACTERS;
  private cut: boolean = false;

  public get isSpent(): boolean {
    return this.pieces <= 0 || this.characters <= 0;
  }

  /** Whether something of the file is not shown. */
  public get wasCut(): boolean {
    return this.cut || this.isSpent;
  }

  public noteCut(): void {
    this.cut = true;
  }

  /** Counts one piece; returns as much of its text as may be shown. */
  public take(text: string): string {
    this.pieces -= 1;
    const shown: string = text.slice(0, Math.max(0, this.characters));
    this.characters -= text.length;
    return shown;
  }
}

const LAST_LEVEL: number = 6;

function withoutEmptyEnd(row: readonly string[]): string[] {
  return row.slice(0, row.findLastIndex((cell: string) => cell !== "") + 1);
}

function isFilled(row: readonly string[]): boolean {
  return row.length > 0;
}

class BlockReader {
  public readonly blocks: Block[] = [];
  private text: string = "";
  /** Whether `text` is more than spaces. */
  private hasText: boolean = false;
  private level: number | null = null;
  /** The table being read; one inside another is read as text of its cell. */
  private rows: string[][] | null = null;
  private tableDepth: number = 0;
  /** How many cells of the row the one being read stands for. */
  private cellCount: number = 1;
  private ignoredDepth: number = 0;
  private textDepth: number = 0;

  public constructor(
    private readonly dialect: Dialect,
    private readonly budget: Budget,
  ) {}

  public get isFull(): boolean {
    return this.blocks.length >= MOST_BLOCKS || this.budget.isSpent;
  }

  public read(token: XmlToken): void {
    if (token.kind === "text") this.add(token.text);
    else if (token.kind === "open") this.open(token);
    else this.close(token.name);
  }

  /** Keeps what was read when the file, or the budget, ends inside a table. */
  public finish(): void {
    if (this.tableDepth > 0) {
      this.tableDepth = 1;
      this.closeTable();
    }
    this.endParagraph();
  }

  /** Ends the paragraph being read, when it holds anything. */
  public endParagraph(): void {
    const level: number | null = this.level;
    this.level = null;
    if (this.rows !== null) return;
    const hadText: boolean = this.hasText;
    const text: string = this.takeText();
    if (!hadText) return;
    if (level === null) this.blocks.push({ kind: "paragraph", text });
    else this.blocks.push({ kind: "heading", level: Math.min(level, LAST_LEVEL), text });
  }

  /** The text read so far, which starts anew. */
  private takeText(): string {
    const text: string = this.budget.take(this.text.trim());
    this.text = "";
    this.hasText = false;
    return text;
  }

  private add(text: string): void {
    if (this.ignoredDepth > 0) return;
    if (this.dialect.textIn !== null && this.textDepth === 0) return;
    // Outside `textIn`, line ends and indents only lay out the file.
    this.text += this.dialect.textIn === null ? text.replace(/\s+/gu, " ") : text;
    this.hasText ||= /\S/u.test(text);
  }

  private open(tag: OpenTag): void {
    const { name }: OpenTag = tag;
    if (this.dialect.ignored.has(name)) this.ignoredDepth += 1;
    if (name === this.dialect.textIn) this.textDepth += 1;
    // A level given before the paragraph starts, as slides do, is kept for it.
    const isNext: boolean = this.dialect.paragraphs.has(name) && this.hasText;
    if (isNext && this.rows === null) this.endParagraph();
    this.level = this.dialect.headingLevel(tag) ?? this.level;
    if (name === this.dialect.table) this.openTable();
    else if (this.tableDepth === 1) this.openCell(tag);
    this.text += this.dialect.marks.get(name) ?? "";
  }

  private openTable(): void {
    this.tableDepth += 1;
    if (this.tableDepth > 1) return;
    this.endParagraph();
    this.rows = [];
  }

  private openRow(): void {
    if (this.rows === null || this.rows.length >= MOST_ROWS) this.budget.noteCut();
    else this.rows.push([]);
  }

  private openCell(tag: OpenTag): void {
    const { name }: OpenTag = tag;
    if (name === this.dialect.row) this.openRow();
    if (!this.dialect.cells.has(name)) return;
    this.text = "";
    this.hasText = false;
    const repeats: string | undefined = tag.attributes.get(this.dialect.repeats ?? "");
    this.cellCount = Number(repeats ?? 1) || 1;
  }

  private close(name: string): void {
    if (this.dialect.ignored.has(name)) this.ignoredDepth = Math.max(0, this.ignoredDepth - 1);
    if (name === this.dialect.textIn) this.textDepth = Math.max(0, this.textDepth - 1);
    if (this.dialect.paragraphs.has(name)) {
      if (this.rows === null) this.endParagraph();
      else this.text += "\n";
    }
    if (this.tableDepth === 1 && this.dialect.cells.has(name)) this.closeCell();
    if (name === this.dialect.table && this.tableDepth > 0) this.closeTable();
  }

  private closeCell(): void {
    const row: string[] | undefined = this.rows?.at(-1);
    const count: number = Math.min(this.cellCount, MOST_COLUMNS - (row?.length ?? 0));
    const text: string = this.takeText();
    for (let added: number = 0; added < count && !this.budget.isSpent; added += 1) {
      row?.push(added === 0 ? text : this.budget.take(text));
    }
  }

  private closeTable(): void {
    this.tableDepth -= 1;
    if (this.tableDepth > 0) return;
    const rows: string[][] = (this.rows ?? []).map(withoutEmptyEnd).filter(isFilled);
    this.rows = null;
    this.text = "";
    this.hasText = false;
    this.level = null;
    if (rows.length > 0) this.blocks.push({ kind: "table", rows });
  }
}

export function readBlocks(
  tokens: Iterable<XmlToken>,
  dialect: Dialect,
  budget: Budget = new Budget(),
): Block[] {
  const reader: BlockReader = new BlockReader(dialect, budget);
  for (const token of tokens) {
    reader.read(token);
    if (reader.isFull) {
      budget.noteCut();
      break;
    }
  }
  reader.finish();
  return reader.blocks;
}
