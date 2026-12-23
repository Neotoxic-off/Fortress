import { kindLabel } from "./grid.js";
import { fileKind, isPreviewable, type FileNode, type NodeId, type VaultNode } from "./model.js";

export type SortKey = "name" | "kind" | "modified" | "size";
export type SortDirection = "ascending" | "descending";

export interface SortOrder {
  readonly key: SortKey;
  readonly direction: SortDirection;
}

type Comparator = (left: VaultNode, right: VaultNode) => number;

export const SORT_KEYS: readonly SortKey[] = ["name", "kind", "modified", "size"];
export const SORT_DIRECTIONS: readonly SortDirection[] = ["ascending", "descending"];
export const DEFAULT_SORT: SortOrder = { key: "name", direction: "ascending" };

export const SORT_LABELS: Readonly<Record<SortKey | SortDirection, string>> = {
  name: "Name",
  kind: "Kind",
  modified: "Date Modified",
  size: "Size",
  ascending: "Ascending",
  descending: "Descending",
};

const collator: Intl.Collator = new Intl.Collator("en", { numeric: true, sensitivity: "base" });

const byName: Comparator = (left: VaultNode, right: VaultNode): number =>
  collator.compare(left.name, right.name);

/** Folders have no size of their own: between folders, size ties. */
function sizeOf(node: VaultNode): number {
  return node.kind === "file" ? node.size : 0;
}

const COMPARATORS: Readonly<Record<SortKey, Comparator>> = {
  name: byName,
  kind: (left: VaultNode, right: VaultNode): number =>
    collator.compare(kindLabel(left), kindLabel(right)),
  modified: (left: VaultNode, right: VaultNode): number => left.modified - right.modified,
  size: (left: VaultNode, right: VaultNode): number => sizeOf(left) - sizeOf(right),
};

/** Folders first, then `order`; ties fall back to the name, A to Z. */
export function compareBy(order: SortOrder): Comparator {
  const sign: number = order.direction === "ascending" ? 1 : -1;
  const compare: Comparator = COMPARATORS[order.key];
  return (left: VaultNode, right: VaultNode): number => {
    if (left.kind !== right.kind) return left.kind === "folder" ? -1 : 1;
    const primary: number = sign * compare(left, right);
    return primary !== 0 ? primary : byName(left, right);
  };
}

export function sortNodes(nodes: readonly VaultNode[], order: SortOrder): VaultNode[] {
  return [...nodes].sort(compareBy(order));
}

/** The files a preview can show among `nodes` and inside their folders, as the browser orders them. */
export function previewableFiles(
  nodes: readonly VaultNode[],
  children: ReadonlyMap<NodeId | null, readonly VaultNode[]>,
  order: SortOrder,
): FileNode[] {
  return nodes.flatMap((node: VaultNode): FileNode[] => {
    if (node.kind === "folder") {
      return previewableFiles(sortNodes(children.get(node.id) ?? [], order), children, order);
    }
    return isPreviewable(fileKind(node.mime)) ? [node] : [];
  });
}

/** A column header click: the sorted column flips its direction, another starts ascending. */
export function nextSort(current: SortOrder, key: SortKey): SortOrder {
  if (current.key !== key) return { key, direction: "ascending" };
  return { key, direction: current.direction === "ascending" ? "descending" : "ascending" };
}

/** The `aria-sort` value of the column that sorts by `key`. */
export function ariaSort(current: SortOrder, key: SortKey): SortDirection | "none" {
  return current.key === key ? current.direction : "none";
}

/** The sort key named by a `data-sort-key` attribute, or undefined for anything else. */
export function sortKeyNamed(name: string | undefined): SortKey | undefined {
  return SORT_KEYS.find((key: SortKey) => key === name);
}
