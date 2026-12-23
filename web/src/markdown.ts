import { element } from "./dom.js";

export type Inline =
  | { readonly kind: "text" | "code"; readonly text: string }
  | { readonly kind: "strong" | "emphasis"; readonly children: readonly Inline[] }
  | { readonly kind: "link"; readonly children: readonly Inline[]; readonly url: string };

export interface ListItem {
  /** null for a plain item, true or false for a task item. */
  readonly checked: boolean | null;
  readonly content: readonly Inline[];
}

export type Block =
  | { readonly kind: "heading"; readonly level: number; readonly content: readonly Inline[] }
  | { readonly kind: "paragraph"; readonly content: readonly Inline[] }
  | {
      readonly kind: "list";
      readonly ordered: boolean;
      readonly start: number;
      readonly items: readonly ListItem[];
    }
  | { readonly kind: "code"; readonly language: string; readonly text: string }
  | { readonly kind: "quote"; readonly blocks: readonly Block[] }
  | { readonly kind: "rule" };

interface Parsed {
  readonly block: Block;
  readonly next: number;
}

type BlockRule = (lines: readonly string[], start: number, depth: number) => Parsed | null;

/** Text being parsed for inline marks, with the next known position of each delimiter. */
interface InlineSource {
  readonly text: string;
  readonly depth: number;
  readonly next: Map<string, number>;
}

interface InlineMatch {
  readonly node: Inline;
  readonly end: number;
}

type InlineRule = (source: InlineSource, start: number) => InlineMatch | null;

// Nesting beyond these depths is shown as plain text, so hostile input cannot exhaust the stack.
const MAX_QUOTE_DEPTH: number = 8;
const MAX_INLINE_DEPTH: number = 8;

const FENCE: RegExp = /^ {0,3}(`{3,}|~{3,})[ \t]*([^`\s]*)/;
const HEADING: RegExp = /^ {0,3}(#{1,6})(?:[ \t]+(.*))?$/;
const CLOSING_HASHES: RegExp = /(?:^|[ \t])#+$/;
const RULE: RegExp = /^ {0,3}([-*_])(?:[ \t]*\1){2,}[ \t]*$/;
const QUOTE: RegExp = /^ {0,3}> ?/;
const LIST_ITEM: RegExp = /^[ \t]*([-*+]|\d{1,9}[.)])(?:[ \t]+(.*))?$/;
const CONTINUATION: RegExp = /^[ \t]+\S/;
const TASK: RegExp = /^\[([ xX])\](?:[ \t]+([\s\S]*))?$/;
const ESCAPABLE: RegExp = /[!-/:-@[-`{-~]/;
const WORD_CHARACTER: RegExp = /[\p{L}\p{N}]/u;
const HEADING_TAGS: readonly ["h1", "h2", "h3", "h4", "h5", "h6"] = [
  "h1",
  "h2",
  "h3",
  "h4",
  "h5",
  "h6",
];
const INLINE_MARKS: Set<string> = new Set(["\\", "`", "*", "_", "[", "!"]);

export function parseMarkdown(text: string): Block[] {
  return parseBlocks(text.replace(/\r\n?/g, "\n").split("\n"), 0);
}

function parseBlocks(lines: readonly string[], depth: number): Block[] {
  const blocks: Block[] = [];
  let index: number = 0;
  while (index < lines.length) {
    if (isBlank(lines[index] ?? "")) {
      index += 1;
      continue;
    }
    const parsed: Parsed = parseBlock(lines, index, depth);
    blocks.push(parsed.block);
    index = parsed.next;
  }
  return blocks;
}

function parseBlock(lines: readonly string[], start: number, depth: number): Parsed {
  for (const rule of BLOCK_RULES) {
    const parsed: Parsed | null = rule(lines, start, depth);
    if (parsed !== null) return parsed;
  }
  return parseParagraph(lines, start);
}

function isBlank(line: string): boolean {
  return line.trim() === "";
}

function parseFence(lines: readonly string[], start: number): Parsed | null {
  const match: RegExpExecArray | null = FENCE.exec(lines[start] ?? "");
  if (match === null) return null;
  const [, fence = "```", language = ""]: RegExpExecArray = match;
  const isClosing = (line: string): boolean =>
    line.trim().startsWith(fence) && line.trim().replaceAll(fence.charAt(0), "") === "";
  let end: number = start + 1;
  while (end < lines.length && !isClosing(lines[end] ?? "")) end += 1;
  const text: string = lines.slice(start + 1, end).join("\n");
  return { block: { kind: "code", language, text }, next: end + 1 };
}

function parseHeading(lines: readonly string[], start: number): Parsed | null {
  const match: RegExpExecArray | null = HEADING.exec(lines[start] ?? "");
  if (match === null) return null;
  const [, hashes = "#", raw = ""]: RegExpExecArray = match;
  const title: string = raw.trimEnd().replace(CLOSING_HASHES, "").trimEnd();
  const block: Block = { kind: "heading", level: hashes.length, content: parseInline(title) };
  return { block, next: start + 1 };
}

function parseRule(lines: readonly string[], start: number): Parsed | null {
  return RULE.test(lines[start] ?? "") ? { block: { kind: "rule" }, next: start + 1 } : null;
}

function parseQuote(lines: readonly string[], start: number, depth: number): Parsed | null {
  if (depth >= MAX_QUOTE_DEPTH) return null;
  let end: number = start;
  while (end < lines.length && QUOTE.test(lines[end] ?? "")) end += 1;
  if (end === start) return null;
  const inner: string[] = lines.slice(start, end).map((line: string) => line.replace(QUOTE, ""));
  return { block: { kind: "quote", blocks: parseBlocks(inner, depth + 1) }, next: end };
}

// shortcut: nested lists are flattened into one level, add indentation tracking if users need trees.
function parseList(lines: readonly string[], start: number): Parsed | null {
  const marker: string | undefined = LIST_ITEM.exec(lines[start] ?? "")?.[1];
  if (marker === undefined) return null;
  const ordered: boolean = isOrdered(marker);
  const items: string[][] = [];
  let end: number = start;
  for (; end < lines.length; end += 1) {
    const line: string = lines[end] ?? "";
    const item: RegExpExecArray | null = LIST_ITEM.exec(line);
    if (item === null && CONTINUATION.test(line)) items.at(-1)?.push(line.trim());
    else if (item !== null && isOrdered(item[1] ?? "") === ordered) items.push([item[2] ?? ""]);
    else break;
  }
  const block: Block = {
    kind: "list",
    ordered,
    start: ordered ? Number.parseInt(marker, 10) : 1,
    items: items.map((parts: readonly string[]) => parseListItem(parts.join("\n"))),
  };
  return { block, next: end };
}

function isOrdered(marker: string): boolean {
  return /\d/.test(marker);
}

function parseListItem(text: string): ListItem {
  const task: RegExpExecArray | null = TASK.exec(text);
  if (task === null) return { checked: null, content: parseInline(text) };
  return { checked: task[1] !== " ", content: parseInline(task[2] ?? "") };
}

function startsBlock(line: string): boolean {
  return [FENCE, HEADING, RULE, QUOTE, LIST_ITEM].some((pattern: RegExp) => pattern.test(line));
}

function parseParagraph(lines: readonly string[], start: number): Parsed {
  let end: number = start + 1;
  while (end < lines.length && !isBlank(lines[end] ?? "") && !startsBlock(lines[end] ?? "")) {
    end += 1;
  }
  const text: string = lines
    .slice(start, end)
    .map((line: string) => line.trim())
    .join("\n");
  return { block: { kind: "paragraph", content: parseInline(text) }, next: end };
}

const BLOCK_RULES: readonly BlockRule[] = [
  parseFence,
  parseHeading,
  parseRule,
  parseQuote,
  parseList,
];

function parseInline(text: string, depth: number = 0): Inline[] {
  if (depth >= MAX_INLINE_DEPTH) return text === "" ? [] : [{ kind: "text", text }];
  const source: InlineSource = { text, depth, next: new Map() };
  const nodes: Inline[] = [];
  let index: number = 0;
  while (index < text.length) {
    const match: InlineMatch | null = INLINE_MARKS.has(text.charAt(index))
      ? matchInline(source, index)
      : null;
    appendInline(nodes, match?.node ?? { kind: "text", text: text.charAt(index) });
    index = match?.end ?? index + 1;
  }
  return nodes;
}

/** Adds `node`, joining it to the previous node when both are plain text. */
function appendInline(nodes: Inline[], node: Inline): void {
  const last: Inline | undefined = nodes.at(-1);
  if (node.kind === "text" && last?.kind === "text") {
    nodes[nodes.length - 1] = { kind: "text", text: last.text + node.text };
  } else {
    nodes.push(node);
  }
}

function matchInline(source: InlineSource, start: number): InlineMatch | null {
  for (const rule of INLINE_RULES) {
    const match: InlineMatch | null = rule(source, start);
    if (match !== null) return match;
  }
  return null;
}

/**
 * First position of `token` at or after `from`. Positions are remembered per token and
 * searches only move forward, so a paragraph full of unclosed marks stays linear.
 */
function findNext(source: InlineSource, token: string, from: number): number {
  const known: number | undefined = source.next.get(token);
  if (known !== undefined && (known === -1 || known >= from)) return known;
  const found: number = source.text.indexOf(token, from);
  source.next.set(token, found);
  return found;
}

function matchEscape(source: InlineSource, start: number): InlineMatch | null {
  const next: string = source.text.charAt(start + 1);
  if (source.text.charAt(start) !== "\\" || !ESCAPABLE.test(next)) return null;
  return { node: { kind: "text", text: next }, end: start + 2 };
}

function matchCode(source: InlineSource, start: number): InlineMatch | null {
  const { text }: InlineSource = source;
  if (text.charAt(start) !== "`") return null;
  let open: number = start;
  while (text.charAt(open) === "`") open += 1;
  const fence: string = text.slice(start, open);
  const close: number = findNext(source, fence, open);
  if (close < 0) return null;
  return { node: { kind: "code", text: text.slice(open, close) }, end: close + fence.length };
}

function matchLink(source: InlineSource, start: number): InlineMatch | null {
  const { text }: InlineSource = source;
  const open: number = text.charAt(start) === "!" ? start + 1 : start;
  if (text.charAt(open) !== "[") return null;
  const labelEnd: number = findNext(source, "]", open + 1);
  if (labelEnd < 0 || text.charAt(labelEnd + 1) !== "(") return null;
  const urlEnd: number = findNext(source, ")", labelEnd + 2);
  if (urlEnd < 0) return null;
  const children: Inline[] = parseInline(text.slice(open + 1, labelEnd), source.depth + 1);
  const url: string = text.slice(labelEnd + 2, urlEnd).trim();
  return { node: { kind: "link", children, url }, end: urlEnd + 1 };
}

function matchEmphasis(source: InlineSource, start: number): InlineMatch | null {
  const { text }: InlineSource = source;
  const mark: string = text.charAt(start);
  if (mark !== "*" && mark !== "_") return null;
  // An underscore inside a word (snake_case) is a letter, not a mark.
  if (mark === "_" && WORD_CHARACTER.test(text.charAt(start - 1))) return null;
  const delimiter: string = text.charAt(start + 1) === mark ? mark + mark : mark;
  const open: number = start + delimiter.length;
  if (open >= text.length || /\s/.test(text.charAt(open))) return null;
  const close: number = findNext(source, delimiter, open + 1);
  if (close < 0) return null;
  const kind: "strong" | "emphasis" = delimiter.length === 2 ? "strong" : "emphasis";
  const children: Inline[] = parseInline(text.slice(open, close), source.depth + 1);
  return { node: { kind, children }, end: close + delimiter.length };
}

const INLINE_RULES: readonly InlineRule[] = [matchEscape, matchCode, matchLink, matchEmphasis];

/** DOM nodes for parsed Markdown; every piece of text goes in as text, never as markup. */
export function renderMarkdown(blocks: readonly Block[]): DocumentFragment {
  const fragment: DocumentFragment = document.createDocumentFragment();
  fragment.append(...blocks.map(renderBlock));
  return fragment;
}

function renderBlock(block: Block): HTMLElement {
  switch (block.kind) {
    case "heading":
      return withInline(element(HEADING_TAGS[block.level - 1] ?? "h6"), block.content);
    case "paragraph":
      return withInline(element("p"), block.content);
    case "list":
      return renderList(block.ordered, block.start, block.items);
    case "code":
      return renderCode(block.text);
    case "quote":
      return withChildren(element("blockquote"), block.blocks.map(renderBlock));
    case "rule":
      return element("hr");
  }
}

function renderList(ordered: boolean, start: number, items: readonly ListItem[]): HTMLElement {
  const list: HTMLUListElement = ordered ? element("ol") : element("ul");
  if (ordered && start !== 1) list.setAttribute("start", String(start));
  return withChildren(list, items.map(renderListItem));
}

function renderListItem(item: ListItem): HTMLElement {
  const entry: HTMLLIElement = withInline(element("li"), item.content);
  if (item.checked === null) return entry;
  const box: HTMLInputElement = element("input");
  box.type = "checkbox";
  box.checked = item.checked;
  box.disabled = true;
  entry.classList.add("task");
  entry.prepend(box);
  return entry;
}

function renderCode(text: string): HTMLElement {
  const code: HTMLElement = element("code", "", text);
  return withChildren(element("pre"), [code]);
}

function renderInline(node: Inline): Node {
  switch (node.kind) {
    case "text":
      return document.createTextNode(node.text);
    case "code":
      return element("code", "", node.text);
    case "strong":
      return withInline(element("strong"), node.children);
    case "emphasis":
      return withInline(element("em"), node.children);
    case "link":
      return renderLink(node.children, node.url);
  }
}

/** Links never navigate out of the vault: the text shows, the address is in the tooltip. */
function renderLink(children: readonly Inline[], url: string): HTMLElement {
  const link: HTMLSpanElement = withInline(element("span", "md-link"), children);
  link.title = url;
  return link;
}

function withInline<T extends HTMLElement>(parent: T, nodes: readonly Inline[]): T {
  parent.append(...nodes.map(renderInline));
  return parent;
}

function withChildren<T extends HTMLElement>(parent: T, children: readonly Node[]): T {
  parent.append(...children);
  return parent;
}
