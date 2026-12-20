import { button, element, icon, required, type IconName } from "./dom.js";
import {
  ancestry,
  folderRows,
  formatBytes,
  formatCount,
  isFile,
  totalSize,
  type FolderNode,
  type Location,
  type NodeId,
  type TreeRow,
  type VaultNode,
} from "./model.js";

export interface NavEntry {
  readonly label: string;
  readonly icon: IconName;
  readonly target: Location;
  readonly depth: number;
}

export interface SidebarView {
  readonly nodes: readonly VaultNode[];
  readonly byId: ReadonlyMap<NodeId, VaultNode>;
  readonly location: Location;
  readonly searching: boolean;
}

type Go = (location: Location) => void;

export const ROOT_NAME = "Fortress";

/** "12.4 GB encrypted · 1,284 items". */
export function storageSummary(bytes: number, items: number): string {
  return `${formatBytes(bytes)} encrypted · ${formatCount(items, "item")}`;
}

/** The vault root, then its folders in tree order, opened down to the one on screen. */
export function navEntries(view: SidebarView): NavEntry[] {
  const root: NavEntry = { label: ROOT_NAME, icon: "all", target: null, depth: 0 };
  const folders = folderRows(view.nodes, expandedFolders(view)).map((row: TreeRow): NavEntry => ({
    label: row.folder.name,
    icon: "folder",
    target: row.folder.id,
    depth: row.depth + 1,
  }));
  return [root, ...folders];
}

export function renderSidebar(view: SidebarView, go: Go): void {
  required("folder-tree", HTMLElement).replaceChildren(
    ...navEntries(view).map((entry: NavEntry) => navRow(entry, isActive(entry, view), go)),
  );
  required("storage-summary", HTMLElement).textContent = storageSummary(
    totalSize(view.nodes),
    view.nodes.filter(isFile).length,
  );
}

/** The folders on the way to the one on screen, so the tree reveals it. */
function expandedFolders(view: SidebarView): Set<NodeId> {
  return new Set(ancestry(view.byId, view.location).map((folder: FolderNode) => folder.id));
}

function isActive(entry: NavEntry, view: SidebarView): boolean {
  return !view.searching && entry.target === view.location;
}

function navRow(entry: NavEntry, active: boolean, go: Go): HTMLButtonElement {
  const row = button("nav-row folder-row", "", () => {
    go(entry.target);
  });
  row.classList.toggle("is-active", active);
  if (active) row.setAttribute("aria-current", "page");
  row.style.setProperty("--depth", String(entry.depth));
  row.title = entry.label;
  row.append(icon(entry.icon), element("span", "nav-label", entry.label));
  return row;
}
