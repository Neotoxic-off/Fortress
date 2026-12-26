/** Office documents and books: a ZIP archive of XML files, read as text. */

import { Budget, MOST_BLOCKS, readBlocks, type Block, type Dialect } from "./blocks.js";
import { dateStyles, sharedStrings, sheetRows, type Workbook } from "./sheets.js";
import { xmlTokens, type OpenTag } from "./xml.js";
import {
  listEntries,
  MOST_UNPACKED_BYTES,
  readEntry,
  type ByteSource,
  type ZipEntry,
  type ZipListing,
} from "./zip.js";

const NONE: ReadonlySet<string> = new Set<string>();
const NOT_READABLE: string = "This document has no text Fortress can read.";
const MOST_PARTS: number = 200;
const MOST_FILES: number = 20_000;
/** Names of the heading styles in the languages Word translates them to, "Heading 2" or "Titre2". */
const HEADING_STYLE: RegExp =
  /^(?:heading|title|titre|titel|berschrift|überschrift|ttulo|título|titolo)\D{0,2}(\d)?/iu;
const HTML_HEADING: RegExp = /^h([1-6])$/u;

const WORD: Dialect = {
  paragraphs: new Set(["p"]),
  table: "tbl",
  row: "tr",
  cells: new Set(["tc"]),
  repeats: null,
  textIn: "t",
  ignored: NONE,
  marks: new Map([
    ["tab", "\t"],
    ["br", "\n"],
    ["cr", "\n"],
  ]),
  headingLevel: (tag: OpenTag): number | null => {
    if (tag.name !== "pStyle") return null;
    const match: RegExpExecArray | null = HEADING_STYLE.exec(tag.attributes.get("w:val") ?? "");
    return match === null ? null : Number(match[1] ?? 1);
  },
};

const SLIDE: Dialect = { ...WORD, headingLevel: slideTitle };

const OPEN_DOCUMENT: Dialect = {
  paragraphs: new Set(["p", "h"]),
  table: "table",
  row: "table-row",
  cells: new Set(["table-cell"]),
  repeats: "table:number-columns-repeated",
  textIn: null,
  ignored: new Set(["annotation", "tracked-changes", "notes", "automatic-styles", "forms"]),
  marks: new Map([
    ["tab", "\t"],
    ["line-break", "\n"],
    ["s", " "],
  ]),
  headingLevel: (tag: OpenTag): number | null =>
    tag.name === "h" ? Number(tag.attributes.get("text:outline-level") ?? 1) || 1 : null,
};

export const WEB_PAGE: Dialect = {
  paragraphs: new Set(["p", "div", "li", "blockquote", "h1", "h2", "h3", "h4", "h5", "h6", "pre"]),
  table: "table",
  row: "tr",
  cells: new Set(["td", "th"]),
  repeats: null,
  textIn: null,
  ignored: new Set(["script", "style", "head", "template", "svg"]),
  marks: new Map([["br", "\n"]]),
  headingLevel: (tag: OpenTag): number | null => {
    const level: string | undefined = HTML_HEADING.exec(tag.name)?.[1];
    return level === undefined ? null : Number(level);
  },
};

/** A title placeholder says so before its paragraph starts. */
function slideTitle(tag: OpenTag): number | null {
  const type: string = tag.attributes.get("type") ?? "";
  return tag.name === "ph" && (type === "title" || type === "ctrTitle") ? 2 : null;
}

/** The XML files of a document, by name. All together they unpack to a limited size. */
class Package {
  private left: number = MOST_UNPACKED_BYTES * 2;

  private constructor(
    private readonly source: ByteSource,
    private readonly entries: ReadonlyMap<string, ZipEntry>,
  ) {}

  public static async open(source: ByteSource): Promise<Package> {
    const { entries }: ZipListing = await listEntries(source);
    return new Package(
      source,
      new Map(entries.map((entry: ZipEntry): [string, ZipEntry] => [entry.name, entry])),
    );
  }

  public has(name: string): boolean {
    return this.entries.has(name);
  }

  /** Empty for a file the document does not hold: many are optional. */
  public async text(name: string): Promise<string> {
    const entry: ZipEntry | undefined = this.entries.get(name);
    if (entry === undefined) return "";
    const bytes: Uint8Array = await readEntry(
      this.source,
      entry,
      Math.min(this.left, MOST_UNPACKED_BYTES),
    );
    this.left -= bytes.length;
    return new TextDecoder().decode(bytes);
  }
}

/** `target` as written in a file of `folder`, with "../" followed. */
export function resolvePath(folder: string, target: string): string {
  if (target.startsWith("/")) return target.slice(1);
  const parts: string[] = [];
  for (const part of `${folder}/${target}`.split("/")) {
    if (part === "..") parts.pop();
    else if (part !== "" && part !== ".") parts.push(part);
  }
  return parts.join("/");
}

/** The first tags called `name`: never the list of a whole file, which could fill the memory. */
function openTags(xml: string, name: string, most: number = MOST_FILES): OpenTag[] {
  const found: OpenTag[] = [];
  for (const token of xmlTokens(xml)) {
    if (token.kind === "open" && token.name === name) found.push(token);
    if (found.length >= most) break;
  }
  return found;
}

/** The first `MOST_PARTS` slides, sheets or chapters. */
function parts(xml: string, name: string, budget: Budget): OpenTag[] {
  const found: OpenTag[] = openTags(xml, name, MOST_PARTS + 1);
  if (found.length > MOST_PARTS) budget.noteCut();
  return found.slice(0, MOST_PARTS);
}

/** `href` without its "%20"; as it is when it is not well written. */
function decodedPath(href: string): string {
  try {
    return decodeURI(href);
  } catch {
    return href;
  }
}

/** The files a part of a Microsoft document names, by id. */
async function relations(
  document: Package,
  folder: string,
  part: string,
): Promise<Map<string, string>> {
  const xml: string = await document.text(`${folder}/_rels/${part}.rels`);
  return new Map(
    openTags(xml, "Relationship").map((tag: OpenTag): [string, string] => [
      tag.attributes.get("Id") ?? "",
      resolvePath(folder, tag.attributes.get("Target") ?? ""),
    ]),
  );
}

/** Whether nothing more may be shown; what is left of the document is then noted as cut. */
function isFull(blocks: readonly Block[], budget: Budget): boolean {
  const full: boolean = blocks.length >= MOST_BLOCKS || budget.isSpent;
  if (full) budget.noteCut();
  return full;
}

function append(blocks: Block[], more: readonly Block[]): void {
  for (const block of more) blocks.push(block);
}

async function slides(document: Package, budget: Budget): Promise<Block[]> {
  const files: Map<string, string> = await relations(document, "ppt", "presentation.xml");
  const xml: string = await document.text("ppt/presentation.xml");
  const blocks: Block[] = [];
  for (const [index, slide] of parts(xml, "sldId", budget).entries()) {
    const name: string = files.get(slide.attributes.get("r:id") ?? "") ?? "";
    blocks.push({ kind: "heading", level: 1, text: `Slide ${String(index + 1)}` });
    append(blocks, readBlocks(xmlTokens(await document.text(name)), SLIDE, budget));
    if (isFull(blocks, budget)) break;
  }
  return blocks;
}

async function workbook(document: Package, budget: Budget): Promise<Block[]> {
  const files: Map<string, string> = await relations(document, "xl", "workbook.xml");
  const xml: string = await document.text("xl/workbook.xml");
  const from1904: string | undefined = openTags(xml, "workbookPr", 1)[0]?.attributes.get(
    "date1904",
  );
  const book: Workbook = {
    strings: sharedStrings(await document.text("xl/sharedStrings.xml")),
    dateStyles: dateStyles(await document.text("xl/styles.xml")),
    countsFrom1904: from1904 === "1" || from1904 === "true",
  };
  const blocks: Block[] = [];
  for (const sheet of parts(xml, "sheet", budget)) {
    const name: string = files.get(sheet.attributes.get("r:id") ?? "") ?? "";
    const rows: string[][] = sheetRows(await document.text(name), book, budget);
    blocks.push({ kind: "heading", level: 2, text: sheet.attributes.get("name") ?? "" });
    if (rows.length > 0) blocks.push({ kind: "table", rows });
    if (isFull(blocks, budget)) break;
  }
  return blocks;
}

/** The chapters of a book, in reading order. */
async function book(document: Package, budget: Budget): Promise<Block[]> {
  const container: string = await document.text("META-INF/container.xml");
  const root: string = openTags(container, "rootfile", 1)[0]?.attributes.get("full-path") ?? "";
  const opf: string = await document.text(root);
  const folder: string = root.split("/").slice(0, -1).join("/");
  const files: Map<string, string> = new Map(
    openTags(opf, "item").map((item: OpenTag): [string, string] => [
      item.attributes.get("id") ?? "",
      item.attributes.get("href") ?? "",
    ]),
  );
  const blocks: Block[] = [];
  for (const chapter of parts(opf, "itemref", budget)) {
    const href: string = files.get(chapter.attributes.get("idref") ?? "") ?? "";
    const page: string = await document.text(resolvePath(folder, decodedPath(href)));
    append(blocks, readBlocks(xmlTokens(page), WEB_PAGE, budget));
    if (isFull(blocks, budget)) break;
  }
  return blocks;
}

/** The text of a document, whatever its kind: told by the files it holds, not by its name. */
export async function readDocument(
  source: ByteSource,
  budget: Budget = new Budget(),
): Promise<Block[]> {
  const document: Package = await Package.open(source);
  if (document.has("word/document.xml")) {
    return readBlocks(xmlTokens(await document.text("word/document.xml")), WORD, budget);
  }
  if (document.has("ppt/presentation.xml")) return slides(document, budget);
  if (document.has("xl/workbook.xml")) return workbook(document, budget);
  if (document.has("META-INF/container.xml")) return book(document, budget);
  if (document.has("content.xml")) {
    return readBlocks(xmlTokens(await document.text("content.xml")), OPEN_DOCUMENT, budget);
  }
  throw new Error(NOT_READABLE);
}
