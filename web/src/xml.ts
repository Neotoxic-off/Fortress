/** A small reader of XML and XHTML: tags and text in order, with no entity a document can define. */

export interface OpenTag {
  readonly kind: "open";
  /** Without its prefix: "p" for `<w:p>`. */
  readonly name: string;
  /** Under their full names, such as "w:val". */
  readonly attributes: ReadonlyMap<string, string>;
}

export interface CloseTag {
  readonly kind: "close";
  readonly name: string;
}

export interface XmlText {
  readonly kind: "text";
  readonly text: string;
}

export type XmlToken = OpenTag | CloseTag | XmlText;

/** Starts at the start of a name only, so a very long one is read once and not from each letter. */
const ATTRIBUTE: RegExp = /(?<![\w:.-])([\w:.-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/gu;
const ENTITY: RegExp = /&(?:#x([\da-f]{1,6})|#(\d{1,7})|(\w{2,8}));/giu;
const LAST_CODE_POINT: number = 0x10ffff;
const NAMED: ReadonlyMap<string, string> = new Map([
  ["amp", "&"],
  ["lt", "<"],
  ["gt", ">"],
  ["quot", '"'],
  ["apos", "'"],
  ["nbsp", "\u00a0"],
]);
/** What is skipped whole, by how it starts and ends. CDATA is read as text. */
const SKIPPED: readonly (readonly [string, string])[] = [
  ["<!--", "-->"],
  ["<?", "?>"],
  ["<!", ">"],
];
const CDATA_START: string = "<![CDATA[";
const CDATA_END: string = "]]>";

function character(code: number): string {
  return code <= LAST_CODE_POINT ? String.fromCodePoint(code) : "";
}

export function decodeEntities(text: string): string {
  return text.replace(ENTITY, (whole: string, hex?: string, decimal?: string, name?: string) => {
    if (hex !== undefined) return character(parseInt(hex, 16));
    if (decimal !== undefined) return character(Number(decimal));
    return NAMED.get(name ?? "") ?? whole;
  });
}

function localName(name: string): string {
  return name.slice(name.indexOf(":") + 1);
}

/** Where the tag opened at `start` ends: a quoted value may hold ">". */
function tagEnd(source: string, start: number): number {
  let quote: string = "";
  for (let index: number = start; index < source.length; index += 1) {
    const at: string = source.charAt(index);
    if (quote !== "") {
      if (at === quote) quote = "";
    } else if (at === '"' || at === "'") {
      quote = at;
    } else if (at === ">") {
      return index;
    }
  }
  return -1;
}

function attributesOf(tag: string): ReadonlyMap<string, string> {
  return new Map(
    Array.from(tag.matchAll(ATTRIBUTE), (match: RegExpExecArray): [string, string] => [
      match[1] ?? "",
      decodeEntities(match[2] ?? match[3] ?? ""),
    ]),
  );
}

function* tagTokens(tag: string): Generator<XmlToken> {
  if (tag.startsWith("/")) {
    yield { kind: "close", name: localName(tag.slice(1).trim()) };
    return;
  }
  const name: string = localName(/^[^\s/]+/u.exec(tag)?.[0] ?? "");
  yield { kind: "open", name, attributes: attributesOf(tag) };
  if (tag.endsWith("/")) yield { kind: "close", name };
}

/** Where the comment, declaration or instruction at `start` ends; `start` when there is none. */
function skipFrom(source: string, start: number): number {
  for (const [opening, closing] of SKIPPED) {
    if (!source.startsWith(opening, start)) continue;
    const end: number = source.indexOf(closing, start + opening.length);
    return end < 0 ? source.length : end + closing.length;
  }
  return start;
}

/** The tokens of `source`. A document cut short or badly made gives what could be read of it. */
export function* xmlTokens(source: string): Generator<XmlToken> {
  let position: number = 0;
  while (position < source.length) {
    const start: number = source.indexOf("<", position);
    const text: string = source.slice(position, start < 0 ? source.length : start);
    if (text !== "") yield { kind: "text", text: decodeEntities(text) };
    if (start < 0) return;
    if (source.startsWith(CDATA_START, start)) {
      const end: number = source.indexOf(CDATA_END, start);
      if (end < 0) return;
      yield { kind: "text", text: source.slice(start + CDATA_START.length, end) };
      position = end + CDATA_END.length;
      continue;
    }
    position = skipFrom(source, start);
    if (position !== start) continue;
    const end: number = tagEnd(source, start + 1);
    if (end < 0) return;
    yield* tagTokens(source.slice(start + 1, end));
    position = end + 1;
  }
}
