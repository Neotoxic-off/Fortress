import type { Location, Marks, NodeId, VaultNode } from "./model.js";

export type FolderColor =
  "blue" | "purple" | "pink" | "red" | "orange" | "yellow" | "green" | "teal";

export const FOLDER_COLORS: readonly FolderColor[] = [
  "blue",
  "purple",
  "pink",
  "red",
  "orange",
  "yellow",
  "green",
  "teal",
];

export const NO_MARKS: Marks = { starred: false, tags: [], color: null };

export type MarksById = ReadonlyMap<NodeId, Marks>;

/** One change to what items are marked with, as the server takes it. */
export type MarkChange =
  | { readonly kind: "star"; readonly on: boolean }
  | { readonly kind: "tag"; readonly name: string; readonly on: boolean }
  | { readonly kind: "color"; readonly color: FolderColor | null };

export const STARRED: string = "starred";
export const STARRED_NAME: string = "Starred";
const TAG_PREFIX: string = "tag:";

/** The page of a tag, among the locations of the browser. */
export function tagLocation(tag: string): string {
  return `${TAG_PREFIX}${tag}`;
}

/** The tag whose page `location` is; null anywhere else. */
export function locationTag(location: Location): string | null {
  return location?.startsWith(TAG_PREFIX) === true ? location.slice(TAG_PREFIX.length) : null;
}

export function isMarkPage(location: Location): boolean {
  return location === STARRED || locationTag(location) !== null;
}

export function marksOf(node: VaultNode): Marks {
  return node.marks ?? NO_MARKS;
}

/** The items with their marks on them. */
export function withMarks(nodes: readonly VaultNode[], marks: MarksById): VaultNode[] {
  return nodes.map((node: VaultNode): VaultNode => {
    const found: Marks | undefined = marks.get(node.id);
    return found === undefined ? node : { ...node, marks: found };
  });
}

/** What the page of the stars or of a tag shows. */
export function markedNodes(nodes: readonly VaultNode[], location: Location): VaultNode[] {
  const tag: string | null = locationTag(location);
  return nodes.filter((node: VaultNode) =>
    tag === null ? marksOf(node).starred : marksOf(node).tags.includes(tag),
  );
}

/** Every tag in use, in reading order. */
export function tagsInUse(nodes: readonly VaultNode[]): string[] {
  const tags: Set<string> = new Set(nodes.flatMap((node: VaultNode) => marksOf(node).tags));
  return [...tags].sort((one: string, other: string) => one.localeCompare(other));
}
