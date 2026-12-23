import { button, element, icon, nameElement, required, type IconName } from "./dom.js";
import {
  ancestry,
  folderRows,
  formatBytes,
  formatCount,
  isFile,
  isTrashed,
  liveNodes,
  PHOTOS,
  totalSize,
  TRASH,
  type FolderNode,
  type Location,
  type NodeId,
  type TreeRow,
  type VaultNode,
  visibleText,
} from "./model.js";
import { isPhoto, PHOTOS_NAME } from "./photos.js";

export interface NavEntry {
  readonly label: string;
  readonly icon: IconName;
  readonly target: Location;
  readonly depth: number;
  /** Items in it, shown next to the label. */
  readonly count?: number;
}

export interface SidebarView {
  /** Everything in the vault, the Trash included. */
  readonly nodes: readonly VaultNode[];
  /** Folders outside the Trash by id. */
  readonly byId: ReadonlyMap<NodeId, VaultNode>;
  readonly location: Location;
  readonly searching: boolean;
}

type Go = (location: Location) => void;

export const ROOT_NAME: string = "Fortress";
export const TRASH_NAME: string = "Trash";
/** The vault root in a row's `data-location`, which holds a folder id or the Trash otherwise. */
const ROOT_LOCATION: string = "";

/** The location a sidebar row's `data-location` names; undefined when it names none. */
export function rowLocation(value: string | undefined): Location | undefined {
  if (value === undefined) return undefined;
  return value === ROOT_LOCATION ? null : value;
}

/** "12.4 GB encrypted · 1,284 items". */
export function storageSummary(bytes: number, items: number): string {
  return `${formatBytes(bytes)} encrypted · ${formatCount(items, "item")}`;
}

/** The vault root, its folders in tree order opened down to the one on screen, then the Trash. */
export function navEntries(view: SidebarView): NavEntry[] {
  const root: NavEntry = { label: ROOT_NAME, icon: "all", target: null, depth: 0 };
  const rows: TreeRow[] = folderRows(liveNodes(view.nodes), expandedFolders(view));
  const folders: NavEntry[] = rows.map((row: TreeRow): NavEntry => ({
    label: row.folder.name,
    icon: "folder",
    target: row.folder.id,
    depth: row.depth + 1,
  }));
  const count: number = view.nodes.filter(isTrashed).length;
  return [root, ...folders, { label: TRASH_NAME, icon: "trash", target: TRASH, depth: 0, count }];
}

/** Photos, above the folders, once the vault holds a photo or a video outside the Trash. */
export function libraryEntries(nodes: readonly VaultNode[]): NavEntry[] {
  if (!liveNodes(nodes).some(isPhoto)) return [];
  return [{ label: PHOTOS_NAME, icon: "photos", target: PHOTOS, depth: 0 }];
}

export function renderSidebar(view: SidebarView, go: Go): void {
  const row = (entry: NavEntry): HTMLButtonElement => navRow(entry, isActive(entry, view), go);
  const library: HTMLButtonElement[] = libraryEntries(view.nodes).map(row);
  required("library-nav", HTMLElement).replaceChildren(...library);
  required("library-section", HTMLElement).hidden = library.length === 0;
  required("folder-tree", HTMLElement).replaceChildren(...navEntries(view).map(row));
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
  const row: HTMLButtonElement = button("nav-row folder-row", "", () => {
    go(entry.target);
  });
  row.classList.toggle("is-active", active);
  if (active) row.setAttribute("aria-current", "page");
  row.style.setProperty("--depth", String(entry.depth));
  row.dataset["location"] = entry.target ?? ROOT_LOCATION;
  row.title = visibleText(entry.label);
  row.append(icon(entry.icon), nameElement("span", "nav-label", entry.label));
  if (entry.count !== undefined && entry.count > 0) {
    row.append(element("span", "nav-count", entry.count.toLocaleString("en-US")));
  }
  return row;
}
