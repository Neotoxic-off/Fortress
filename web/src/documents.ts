/**
 * The preview of documents, archives, mail, fonts and drawings. The viewer loads this only when one
 * is opened. Nothing of a file ever becomes markup: its text is set as text.
 */

import { fetchBytes } from "./api.js";
import { type Block, Budget } from "./blocks.js";
import { parseCsv } from "./csv.js";
import { element, forgetPreviewFont, nameElement, PREVIEW_FONT } from "./dom.js";
import { drawnElements } from "./drawing.js";
import { binaryString, parseMail, type Attachment, type Mail } from "./mail.js";
import { extensionOf, type FileNode, formatBytes, visibleText } from "./model.js";
import { readDocument } from "./office.js";
import { listEntries, type ByteSource, type ZipEntry, type ZipListing } from "./zip.js";

const MOST_WHOLE_BYTES: number = 16 * 1024 * 1024;
const MOST_LISTED: number = 2000;
const TOO_LARGE: string = "This file is too large to preview.";
const TOO_COMPLEX: string = "This drawing is too complex to preview.";
const CUT: string = "Only the start is shown: export the file to see it whole.";
const MOST_NAME_LENGTH: number = 300;
const MOST_DRAWN: number = 200_000;
const FONT_SIZES: readonly number[] = [48, 32, 22, 16];
const PANGRAM: string = "The quick brown fox jumps over the lazy dog. 0123456789";
const HEADING_TAGS: readonly ("h1" | "h2" | "h3" | "h4" | "h5" | "h6")[] = [
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
];

type Builder = (file: FileNode) => Promise<readonly Node[]>;

const BUILDERS: ReadonlyMap<string, Builder> = new Map<string, Builder>([
  ["eml", mailPreview],
  ["svg", drawingPreview],
  ["ttf", fontPreview],
  ["otf", fontPreview],
  ["woff", fontPreview],
  ["woff2", fontPreview],
  ["zip", archivePreview],
  ["jar", archivePreview],
  ["apk", archivePreview],
  ["cbz", archivePreview],
]);

function sourceOf(file: FileNode): ByteSource {
  return {
    size: file.size,
    read: (start: number, end: number) => fetchBytes(file.id, start, end),
  };
}

async function wholeFile(file: FileNode): Promise<Uint8Array<ArrayBuffer>> {
  if (file.size > MOST_WHOLE_BYTES) throw new Error(TOO_LARGE);
  return file.size === 0 ? new Uint8Array() : fetchBytes(file.id, 0, file.size);
}

/** What the sheet of the viewer shows for `file`. */
export function documentPreview(file: FileNode): Promise<readonly Node[]> {
  return (BUILDERS.get(extensionOf(file.name)) ?? officePreview)(file);
}

export function tablePreview(text: string): Node {
  const budget: Budget = new Budget();
  const table: HTMLElement = tableElement(parseCsv(text, budget));
  const shown: DocumentFragment = document.createDocumentFragment();
  shown.append(...cutNotes(budget), table);
  return shown;
}

function cutNotes(budget: Budget): HTMLElement[] {
  return budget.wasCut ? [note(CUT)] : [];
}

async function officePreview(file: FileNode): Promise<readonly Node[]> {
  const budget: Budget = new Budget();
  const blocks: Block[] = await readDocument(sourceOf(file), budget);
  const textOnly: HTMLElement = note("Text only: the layout and the pictures are not shown.");
  return [textOnly, ...cutNotes(budget), article(blocks)];
}

function note(text: string): HTMLElement {
  return element("p", "text-note", text);
}

function article(blocks: readonly Block[]): HTMLElement {
  const shown: HTMLElement = element("article", "markdown document-text");
  shown.append(...blocks.map(blockElement));
  return shown;
}

function blockElement(block: Block): HTMLElement {
  if (block.kind === "table") return tableElement(block.rows);
  if (block.kind === "paragraph") return element("p", "", block.text);
  return element(HEADING_TAGS[block.level - 1] ?? "h6", "", block.text);
}

function tableElement(rows: readonly (readonly string[])[]): HTMLElement {
  const table: HTMLTableElement = element("table", "document-table");
  for (const row of rows) {
    const line: HTMLTableRowElement = table.insertRow();
    for (const cell of row) line.insertCell().textContent = cell;
  }
  const frame: HTMLDivElement = element("div", "document-table-frame");
  frame.append(table);
  return frame;
}

async function archivePreview(file: FileNode): Promise<readonly Node[]> {
  const { entries, isComplete }: ZipListing = await listEntries(sourceOf(file));
  const files: ZipEntry[] = entries.filter((entry: ZipEntry) => !entry.name.endsWith("/"));
  const shown: ZipEntry[] = files.slice(0, MOST_LISTED);
  const count: string = files.length.toLocaleString("en-US");
  const total: string =
    shown.length < files.length
      ? `Showing the first ${MOST_LISTED.toLocaleString("en-US")} of ${count} files.`
      : `${count} ${files.length === 1 ? "file" : "files"}`;
  const damaged: HTMLElement[] = isComplete
    ? []
    : [note("The list of this archive is damaged or too long: it may hold more files.")];
  return [note(total), ...damaged, fileList(shown)];
}

/** An archive may give a name of 64 KB. */
function cutName(name: string): string {
  return name.length > MOST_NAME_LENGTH ? `${name.slice(0, MOST_NAME_LENGTH)}…` : name;
}

function fileList(files: readonly Attachment[]): HTMLElement {
  const list: HTMLUListElement = element("ul", "document-files");
  for (const { name, size } of files) {
    const line: HTMLLIElement = element("li");
    line.append(nameElement("span", "", cutName(name)), element("span", "", formatBytes(size)));
    list.append(line);
  }
  return list;
}

async function mailPreview(file: FileNode): Promise<readonly Node[]> {
  const budget: Budget = new Budget();
  const mail: Mail = parseMail(binaryString(await wholeFile(file)), budget);
  const people: HTMLDListElement = element("dl", "document-mail");
  for (const [label, value] of [
    ["From", mail.from],
    ["To", mail.to],
    ["Date", mail.date],
  ] as const) {
    if (value !== "")
      people.append(element("dt", "", label), element("dd", "", visibleText(value)));
  }
  const shown: Node[] = [element("h2", "", visibleText(mail.subject) || "No subject"), people];
  if (mail.attachments.length > 0) shown.push(fileList(mail.attachments));
  return [...shown, ...cutNotes(budget), article(mail.text)];
}

/** As a picture: a drawing shown that way runs no script and loads nothing. */
async function drawingPreview(file: FileNode): Promise<readonly Node[]> {
  const bytes: Uint8Array<ArrayBuffer> = await wholeFile(file);
  if (drawnElements(new TextDecoder().decode(bytes)) > MOST_DRAWN) throw new Error(TOO_COMPLEX);
  const blob: Blob = new Blob([bytes], { type: "image/svg+xml" });
  const url: string = URL.createObjectURL(blob);
  const drawing: HTMLImageElement = element("img", "document-drawing");
  drawing.alt = visibleText(file.name);
  drawing.src = url;
  try {
    await drawing.decode();
  } finally {
    URL.revokeObjectURL(url);
  }
  return [drawing];
}

async function fontPreview(file: FileNode): Promise<readonly Node[]> {
  const face: FontFace = new FontFace(PREVIEW_FONT, await wholeFile(file));
  await face.load();
  forgetPreviewFont();
  document.fonts.add(face);
  return FONT_SIZES.map((size: number): HTMLElement => {
    const line: HTMLParagraphElement = element("p", "document-font", PANGRAM);
    line.style.fontFamily = PREVIEW_FONT;
    line.style.fontSize = `${String(size)}px`;
    return line;
  });
}
