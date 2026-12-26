import { marksOf } from "./marks.js";
import { compareNodes, fileKind, type FileKind, type VaultNode } from "./model.js";

/** What a word of the query asks of an item. */
type Test = (node: VaultNode) => boolean;

/** Words after `type:`; several name the same kind. */
const KINDS: Readonly<Record<string, readonly (FileKind | "folder")[]>> = {
  folder: ["folder"],
  photo: ["image"],
  image: ["image"],
  video: ["video"],
  audio: ["audio"],
  music: ["audio"],
  pdf: ["pdf"],
  document: ["document", "pdf", "text"],
  text: ["text"],
  archive: ["archive"],
  font: ["font"],
};

/** A quick filter under the search field, which writes its word in the query. */
export interface SearchFilter {
  readonly label: string;
  readonly word: string;
}

export const SEARCH_FILTERS: readonly SearchFilter[] = [
  { label: "Folders", word: "type:folder" },
  { label: "Photos", word: "type:photo" },
  { label: "Videos", word: "type:video" },
  { label: "Audio", word: "type:audio" },
  { label: "Documents", word: "type:document" },
  { label: "Starred", word: "is:starred" },
];

/** A word, or a phrase between quotes, each after an optional `-` and an optional `name:`. */
const WORD: RegExp = /(-?)(?:([a-z]+):)?(?:"([^"]*)"?|([^\s"]+))/giu;
/** "2024", "2024-03" or "2024-03-15". */
const DATE: RegExp = /^(\d{4})(?:-(\d{1,2})(?:-(\d{1,2}))?)?$/u;
const MILLISECONDS: number = 1000;

/** When the year, month or day `text` names starts, in seconds; null when it names none. */
function dateStart(text: string): number | null {
  const [, year, month, day]: (string | undefined)[] = DATE.exec(text) ?? [];
  if (year === undefined) return null;
  const at: number = new Date(Number(year), Number(month ?? 1) - 1, Number(day ?? 1)).getTime();
  return Number.isNaN(at) ? null : at / MILLISECONDS;
}

function nameHolds(text: string): Test {
  const needle: string = text.toLocaleLowerCase();
  return (node: VaultNode): boolean => node.name.toLocaleLowerCase().includes(needle);
}

/** What each `name:value` asks; null when the value makes no sense for it. */
const OPERATORS: Readonly<Record<string, (value: string) => Test | null>> = {
  type: (value: string): Test | null => {
    const kinds: readonly (FileKind | "folder")[] | undefined = Object.hasOwn(KINDS, value)
      ? KINDS[value]
      : undefined;
    if (kinds === undefined) return null;
    return (node: VaultNode): boolean =>
      kinds.includes(node.kind === "folder" ? "folder" : fileKind(node));
  },
  is: (value: string): Test | null =>
    value === "starred" ? (node: VaultNode): boolean => marksOf(node).starred : null,
  tag: (value: string): Test => {
    return (node: VaultNode): boolean =>
      marksOf(node).tags.some((tag: string) => tag.toLocaleLowerCase() === value);
  },
  before: (value: string): Test | null => {
    const limit: number | null = dateStart(value);
    return limit === null ? null : (node: VaultNode): boolean => node.modified < limit;
  },
  after: (value: string): Test | null => {
    const limit: number | null = dateStart(value);
    return limit === null ? null : (node: VaultNode): boolean => node.modified >= limit;
  },
};

function testOf(match: RegExpExecArray): Test | null {
  const [whole, minus, name, phrase, word]: (string | undefined)[] = match;
  const value: string = phrase ?? word ?? "";
  if (value === "") return null;
  const operator: string = (name ?? "").toLowerCase();
  const known: Test | null = Object.hasOwn(OPERATORS, operator)
    ? (OPERATORS[operator]?.(value.toLocaleLowerCase()) ?? null)
    : null;
  // "12:30" or "type:x" is no filter: it is looked for as it is written.
  const written: string = name === undefined ? value : whole.slice(minus?.length ?? 0);
  const test: Test = known ?? nameHolds(written);
  return minus === "-" ? (node: VaultNode): boolean => !test(node) : test;
}

/** The items every word of the query fits, in reading order; none for an empty query. */
export function searchNodes(nodes: readonly VaultNode[], query: string): VaultNode[] {
  const tests: Test[] = [...query.matchAll(WORD)]
    .map(testOf)
    .filter((test: Test | null): test is Test => test !== null);
  if (tests.length === 0) return [];
  return nodes
    .filter((node: VaultNode) => tests.every((test: Test) => test(node)))
    .sort(compareNodes);
}

function words(query: string): string[] {
  return query.split(/\s+/u).filter((word: string) => word !== "");
}

export function hasFilter(query: string, word: string): boolean {
  return words(query).includes(word);
}

/** The query with `word` in it, or without when it was there. */
export function toggleFilter(query: string, word: string): string {
  const kept: string[] = words(query).filter((existing: string) => existing !== word);
  return hasFilter(query, word) ? kept.join(" ") : [...kept, word].join(" ");
}
