import { isStraightRun, PATTERN_HINT } from "./password.js";
import type { ImportProgress, Status } from "./schema.js";

export type NodeId = string;

interface NodeBase {
  readonly id: NodeId;
  readonly parent: NodeId | null;
  readonly name: string;
  /** Seconds since the Unix epoch. */
  readonly modified: number;
  /** When it was moved to the Trash, in seconds since the Unix epoch; unset on what is inside it. */
  readonly trashedAt?: number;
}

export interface FolderNode extends NodeBase {
  readonly kind: "folder";
}

export interface FileNode extends NodeBase {
  readonly kind: "file";
  readonly size: number;
  readonly mime: string;
  /** When a photo was taken, "YYYY-MM-DDTHH:MM:SS" in the camera's local time. */
  readonly taken: string | null;
}

export type VaultNode = FolderNode | FileNode;

export type FileKind = "image" | "video" | "audio" | "pdf" | "text" | "other";

/** Kinds the viewer can show; anything else downloads. */
export type PreviewKind = Exclude<FileKind, "other">;

/** The folder on screen; null is the vault root. */
export type Location = NodeId | null;

export interface TreeRow {
  readonly folder: FolderNode;
  readonly depth: number;
  readonly hasChildren: boolean;
  readonly expanded: boolean;
}

export interface Selection {
  readonly ids: ReadonlySet<NodeId>;
  readonly anchor: NodeId | null;
}

export interface ClickModifiers {
  /** Ctrl or Cmd: add or remove one item. */
  readonly toggle: boolean;
  /** Shift: extend from the anchor. */
  readonly range: boolean;
}

export interface PasswordCheck {
  readonly ready: boolean;
  readonly hint: string;
  /** From 0 to 1, for the strength meter. */
  readonly strength: number;
}

export interface ImportSummary {
  readonly title: string;
  readonly detail: string;
  /** From 0 to 1. */
  readonly ratio: number;
}

export interface KeyPress {
  readonly key: string;
  readonly ctrlKey: boolean;
  readonly metaKey: boolean;
  readonly shiftKey: boolean;
  readonly altKey: boolean;
}

export const VAULT_FOLDER_NAME = "Fortress Vault";
/** The Trash as a location; ids are 32 hex digits, so no folder has this one. */
export const TRASH: Location = "trash";
/** The Photos timeline as a location, which no folder id can be either. */
export const PHOTOS: Location = "photos";
export const EMPTY_SELECTION: Selection = { ids: new Set(), anchor: null };

const BYTE_UNITS = ["KB", "MB", "GB", "TB"] as const;
const STRONG_LENGTH_FACTOR = 1.6;

const collator = new Intl.Collator("en", { numeric: true, sensitivity: "base" });

export function fileKind(mime: string): FileKind {
  if (mime === "application/pdf") return "pdf";
  if (mime === "application/json") return "text";
  if (mime === "image/svg+xml") return "other";
  const [family] = mime.split("/");
  switch (family) {
    case "image":
      return "image";
    case "video":
      return "video";
    case "audio":
      return "audio";
    case "text":
      return "text";
    default:
      return "other";
  }
}

export function isPreviewable(kind: FileKind): kind is PreviewKind {
  return kind !== "other";
}

export function isFolder(node: VaultNode): node is FolderNode {
  return node.kind === "folder";
}

export function isFile(node: VaultNode): node is FileNode {
  return node.kind === "file";
}

/** Folders first, then names in natural order ("2" before "10"). */
export function compareNodes(left: VaultNode, right: VaultNode): number {
  if (left.kind !== right.kind) return left.kind === "folder" ? -1 : 1;
  return compareNames(left.name, right.name);
}

/** Names in natural order ("2" before "10"), case and accents ignored. */
export function compareNames(left: string, right: string): number {
  return collator.compare(left, right);
}

export function indexById(nodes: readonly VaultNode[]): Map<NodeId, VaultNode> {
  return new Map(nodes.map((node: VaultNode): [NodeId, VaultNode] => [node.id, node]));
}

export function groupByParent<T extends VaultNode>(nodes: readonly T[]): Map<NodeId | null, T[]> {
  const groups = new Map<NodeId | null, T[]>();
  for (const node of nodes) {
    const siblings = groups.get(node.parent);
    if (siblings === undefined) groups.set(node.parent, [node]);
    else siblings.push(node);
  }
  return groups;
}

export function childrenOf(nodes: readonly VaultNode[], parent: NodeId | null): VaultNode[] {
  return nodes.filter((node: VaultNode) => node.parent === parent).sort(compareNodes);
}

/** Number of direct children of every folder that has any. */
export function childCounts(nodes: readonly VaultNode[]): Map<NodeId, number> {
  const counts = new Map<NodeId, number>();
  for (const node of nodes) {
    if (node.parent !== null) counts.set(node.parent, (counts.get(node.parent) ?? 0) + 1);
  }
  return counts;
}

export function searchNodes(nodes: readonly VaultNode[], query: string): VaultNode[] {
  const needle = query.trim().toLocaleLowerCase();
  if (needle === "") return [];
  return nodes
    .filter((node: VaultNode) => node.name.toLocaleLowerCase().includes(needle))
    .sort(compareNodes);
}

/** The folders from the root down to `id`, both included; empty for the root. */
export function ancestry(byId: ReadonlyMap<NodeId, VaultNode>, id: NodeId | null): FolderNode[] {
  const chain: FolderNode[] = [];
  let cursor = id === null ? undefined : byId.get(id);
  while (cursor?.kind === "folder" && !chain.includes(cursor)) {
    chain.unshift(cursor);
    cursor = cursor.parent === null ? undefined : byId.get(cursor.parent);
  }
  return chain;
}

/**
 * The given ids without those inside another given folder: an action on all of them acts on
 * these, and the vault keeps the rest where they are.
 */
export function outermost(nodes: readonly VaultNode[], ids: readonly NodeId[]): NodeId[] {
  const given = new Set(ids);
  const byId = indexById(nodes);
  return ids.filter((id: NodeId) => {
    const parent = byId.get(id)?.parent ?? null;
    return !ancestry(byId, parent).some((folder: FolderNode) => given.has(folder.id));
  });
}

/** The given ids plus everything inside them. */
export function withDescendants(nodes: readonly VaultNode[], ids: Iterable<NodeId>): Set<NodeId> {
  const children = groupByParent(nodes);
  const result = new Set(ids);
  const queue = [...result];
  for (const id of queue) {
    for (const child of children.get(id) ?? []) {
      if (!result.has(child.id)) {
        result.add(child.id);
        queue.push(child.id);
      }
    }
  }
  return result;
}

export function isTrashed(node: VaultNode): boolean {
  return node.trashedAt !== undefined;
}

/** Everything outside the Trash: trashed items and whatever is inside them are left out. */
export function liveNodes(nodes: readonly VaultNode[]): VaultNode[] {
  const trashed = nodes.filter(isTrashed).map((node: VaultNode) => node.id);
  if (trashed.length === 0) return [...nodes];
  const hidden = withDescendants(nodes, trashed);
  return nodes.filter((node: VaultNode) => !hidden.has(node.id));
}

/** The items moved to the Trash themselves, as the Trash lists them. */
export function trashItems(nodes: readonly VaultNode[]): VaultNode[] {
  return nodes.filter(isTrashed).sort(compareNodes);
}

/**
 * Folder rows in tree order. Children show only under expanded folders;
 * hidden folders and everything inside them are left out.
 */
export function folderRows(
  nodes: readonly VaultNode[],
  expanded: ReadonlySet<NodeId> | "all",
  hidden: ReadonlySet<NodeId> = new Set(),
): TreeRow[] {
  const children = groupByParent(
    nodes.filter(isFolder).filter((folder: FolderNode) => !hidden.has(folder.id)),
  );
  const rows: TreeRow[] = [];
  const visit = (parent: NodeId | null, depth: number): void => {
    for (const folder of (children.get(parent) ?? []).sort(compareNodes)) {
      const isExpanded = expanded === "all" || expanded.has(folder.id);
      const hasChildren = children.has(folder.id);
      rows.push({ folder, depth, hasChildren, expanded: isExpanded && hasChildren });
      if (isExpanded) visit(folder.id, depth + 1);
    }
  };
  visit(null, 0);
  return rows;
}

export function clickSelection(
  selection: Selection,
  order: readonly NodeId[],
  id: NodeId,
  modifiers: ClickModifiers,
): Selection {
  if (modifiers.range && selection.anchor !== null) {
    const base = modifiers.toggle ? selection.ids : new Set<NodeId>();
    return { ids: rangeIds(order, selection.anchor, id, base), anchor: selection.anchor };
  }
  if (modifiers.toggle) {
    const ids = new Set(selection.ids);
    if (ids.has(id)) ids.delete(id);
    else ids.add(id);
    return { ids, anchor: id };
  }
  return selectOnly(id);
}

function rangeIds(
  order: readonly NodeId[],
  from: NodeId,
  to: NodeId,
  base: ReadonlySet<NodeId>,
): Set<NodeId> {
  const start = order.indexOf(from);
  const end = order.indexOf(to);
  if (start < 0 || end < 0) return new Set([...base, to]);
  const [low, high] = start <= end ? [start, end] : [end, start];
  return new Set([...base, ...order.slice(low, high + 1)]);
}

export function selectOnly(id: NodeId): Selection {
  return { ids: new Set([id]), anchor: id };
}

export function selectAll(order: readonly NodeId[]): Selection {
  return { ids: new Set(order), anchor: order[0] ?? null };
}

/** Drops ids that are no longer listed. */
export function retainSelection(selection: Selection, order: readonly NodeId[]): Selection {
  const present = new Set(order);
  const ids = new Set([...selection.ids].filter((id: NodeId) => present.has(id)));
  const anchor =
    selection.anchor !== null && present.has(selection.anchor) ? selection.anchor : null;
  return { ids, anchor };
}

/** Sizes the way Finder shows them: powers of 1000, one decimal below 100. */
export function formatBytes(bytes: number): string {
  if (bytes < 1000) return bytes === 1 ? "1 byte" : `${String(bytes)} bytes`;
  let value = bytes / 1000;
  let unit = 0;
  // 999.5 already prints as "1000" without decimals, so it belongs to the next unit.
  while (value >= 999.5 && unit < BYTE_UNITS.length - 1) {
    value /= 1000;
    unit += 1;
  }
  return `${value.toFixed(value < 99.95 ? 1 : 0)} ${BYTE_UNITS[unit] ?? "TB"}`;
}

export function formatCount(count: number, noun: string): string {
  return `${count.toLocaleString("en-US")} ${count === 1 ? noun : `${noun}s`}`;
}

export function totalSize(nodes: readonly VaultNode[]): number {
  return nodes.filter(isFile).reduce((sum: number, file: FileNode) => sum + file.size, 0);
}

/** "18 items · 3.2 GB", or "Empty". */
export function describeItems(nodes: readonly VaultNode[]): string {
  if (nodes.length === 0) return "Empty";
  const size = totalSize(nodes);
  const count = formatCount(nodes.length, "item");
  return size === 0 ? count : `${count} · ${formatBytes(size)}`;
}

/** "PDF" for "report.pdf"; empty when the name has no extension. */
export function extensionLabel(name: string): string {
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1) return "";
  return name.slice(dot + 1).toUpperCase();
}

/** A stable palette slot for an item, so its color never changes. */
export function paletteIndex(id: NodeId, size: number): number {
  let sum = 0;
  for (const character of id) sum += character.charCodeAt(0);
  return size > 0 ? sum % size : 0;
}

/** Joins with the separator the parent already uses. */
export function joinPath(parent: string, child: string): string {
  const separator = parent.includes("\\") ? "\\" : "/";
  return parent.endsWith(separator) ? `${parent}${child}` : `${parent}${separator}${child}`;
}

export function checkPassword(
  password: string,
  confirmation: string,
  minimum: number,
): PasswordCheck {
  const length = Array.from(password).length;
  const strength = Math.min(1, length / (minimum * STRONG_LENGTH_FACTOR));
  if (length < minimum) {
    const missing = minimum - length;
    const hint =
      length === 0
        ? `Use at least ${String(minimum)} characters.`
        : `${formatCount(missing, "more character")} needed.`;
    return { ready: false, hint, strength };
  }
  if (isStraightRun(password)) return { ready: false, hint: PATTERN_HINT, strength: 0 };
  if (confirmation !== password) {
    const hint =
      confirmation === "" ? "Type the password again to confirm it." : "The passwords don’t match.";
    return { ready: false, hint, strength };
  }
  return { ready: true, hint: "Ready. Keep this password somewhere safe.", strength };
}

/** From 0 to 1: bytes when there are any, else files. */
export function progressRatio(progress: ImportProgress): number {
  const ratio =
    progress.totalBytes > 0
      ? progress.doneBytes / progress.totalBytes
      : progress.totalFiles > 0
        ? progress.doneFiles / progress.totalFiles
        : 0;
  return Math.min(1, Math.max(0, ratio));
}

function bytesDone(progress: ImportProgress): string {
  return `${formatBytes(progress.doneBytes)} of ${formatBytes(progress.totalBytes)}`;
}

function importTitle(progress: ImportProgress): string {
  if (progress.cancelled) return progress.running ? "Cancelling the import…" : "Import cancelled";
  return progress.running ? "Encrypting into your vault" : "Import finished";
}

export function describeImport(progress: ImportProgress): ImportSummary {
  const title = importTitle(progress);
  const counts = `${progress.doneFiles.toLocaleString("en-US")} of ${formatCount(progress.totalFiles, "item")}`;
  return { title, detail: `${counts} · ${bytesDone(progress)}`, ratio: progressRatio(progress) };
}

/** "Exporting 12 of 40…" while running. */
function exportTitle(progress: ImportProgress): string {
  if (progress.cancelled) return progress.running ? "Cancelling the export…" : "Export cancelled";
  const done = progress.doneFiles.toLocaleString("en-US");
  return progress.running
    ? `Exporting ${done} of ${progress.totalFiles.toLocaleString("en-US")}…`
    : "Export finished";
}

export function describeExport(progress: ImportProgress): ImportSummary {
  return {
    title: exportTitle(progress),
    detail: `${bytesDone(progress)} · unencrypted copies`,
    ratio: progressRatio(progress),
  };
}

export type StartScreen = "setup" | "missing" | "lock" | "only" | "app";

/** The screen the vault state calls for; an open vault stays open even when its drive went away. */
export function startScreen(
  status: Pick<Status, "vaultPath" | "initialized" | "unlocked" | "showing">,
): StartScreen {
  if (status.vaultPath === null) return "setup";
  if (status.unlocked) return status.showing ? "only" : "app";
  return status.initialized ? "lock" : "missing";
}

/** The visible slice of a filmstrip: `radius` items on each side of `index`. */
export function stripWindow(length: number, index: number, radius: number): [number, number] {
  const start = Math.max(0, Math.min(index - radius, length - (2 * radius + 1)));
  return [start, Math.min(length, start + 2 * radius + 1)];
}

/** "mod+shift+n" style name of a key press; Ctrl and Cmd both count as "mod". */
export function shortcutName(press: KeyPress): string {
  const parts = [
    press.ctrlKey || press.metaKey ? "mod" : "",
    press.altKey ? "alt" : "",
    press.shiftKey ? "shift" : "",
    press.key.toLowerCase(),
  ];
  return parts.filter((part: string) => part !== "").join("+");
}
