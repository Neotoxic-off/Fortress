import { button, element, icon, nameElement, required, type IconName } from "./dom.js";
import { marksOf, STARRED, STARRED_NAME, tagLocation, tagsInUse } from "./marks.js";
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
import type { SharedFolder } from "./schema.js";
import type { Space } from "./space.js";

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

/** A row of the Shared section: a folder, or a place inside the one on screen. */
export interface SharedEntry extends NavEntry {
  readonly folder: SharedFolder;
}

/** The shared folders, and what is in the one on screen. */
export interface SharedView extends SidebarView {
  readonly folders: readonly SharedFolder[];
  /** The space on screen, which `nodes` are of. */
  readonly space: Space;
}

export interface SharedActions {
  /** Goes to a place in an open folder, or deals with one that is not. */
  readonly go: (folder: SharedFolder, location: Location) => void;
  readonly menu: (folder: SharedFolder, x: number, y: number) => void;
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
export function storageSummary(bytes: number, files: number): string {
  return `${formatBytes(bytes)} encrypted · ${formatCount(files, "file")}`;
}

/** The vault root, its folders in tree order opened down to the one on screen, then the Trash. */
export function navEntries(view: SidebarView): NavEntry[] {
  const root: NavEntry = { label: ROOT_NAME, icon: "all", target: null, depth: 0 };
  return [root, ...folderEntries(view), trashEntry(view, 0)];
}

function folderEntries(view: SidebarView): NavEntry[] {
  const rows: TreeRow[] = folderRows(liveNodes(view.nodes), expandedFolders(view));
  return rows.map((row: TreeRow): NavEntry => ({
    label: row.folder.name,
    icon: "folder",
    target: row.folder.id,
    depth: row.depth + 1,
  }));
}

function trashEntry(view: SidebarView, depth: number): NavEntry {
  const count: number = view.nodes.filter(isTrashed).length;
  return { label: TRASH_NAME, icon: "trash", target: TRASH, depth, count };
}

/** Every shared folder; the one on screen shows its folders and its Trash below it. */
export function sharedEntries(view: SharedView): SharedEntry[] {
  return view.folders.flatMap((folder: SharedFolder): SharedEntry[] => {
    const row: SharedEntry = {
      folder,
      label: folder.name,
      icon: folder.state === "open" ? "people" : "warning",
      target: null,
      depth: 0,
    };
    if (folder.id !== view.space) return [row];
    const inside: NavEntry[] = [...folderEntries(view), trashEntry(view, 1)];
    return [row, ...inside.map((entry: NavEntry): SharedEntry => ({ ...entry, folder }))];
  });
}

/** Above the folders: Photos, Starred and the tags, each once something is in it. */
export function libraryEntries(nodes: readonly VaultNode[]): NavEntry[] {
  const live: readonly VaultNode[] = liveNodes(nodes);
  const entries: NavEntry[] = [];
  if (live.some(isPhoto)) {
    entries.push({ label: PHOTOS_NAME, icon: "photos", target: PHOTOS, depth: 0 });
  }
  if (live.some((node: VaultNode) => marksOf(node).starred)) {
    entries.push({ label: STARRED_NAME, icon: "star", target: STARRED, depth: 0 });
  }
  const tags: NavEntry[] = tagsInUse(live).map((tag: string): NavEntry => ({
    label: tag,
    icon: "tag",
    target: tagLocation(tag),
    depth: 0,
  }));
  return [...entries, ...tags];
}

/** `onScreen` is false while a shared folder is shown: nothing can then be dropped on the vault. */
export function renderSidebar(view: SidebarView, onScreen: boolean, go: Go): void {
  const row = (entry: NavEntry): HTMLButtonElement =>
    navRow(entry, { active: onScreen && isActive(entry, view), takesDrops: onScreen }, () => {
      go(entry.target);
    });
  const library: HTMLButtonElement[] = libraryEntries(view.nodes).map(row);
  required("library-nav", HTMLElement).replaceChildren(...library);
  required("library-section", HTMLElement).hidden = library.length === 0;
  required("folder-tree", HTMLElement).replaceChildren(...navEntries(view).map(row));
  required("storage-summary", HTMLElement).textContent = storageSummary(
    totalSize(view.nodes),
    view.nodes.filter(isFile).length,
  );
}

/** The Shared section; a right-click on a folder opens its menu. */
export function renderShared(view: SharedView, actions: SharedActions): void {
  const rows: HTMLButtonElement[] = sharedEntries(view).map((entry: SharedEntry) => {
    const onScreen: boolean = entry.folder.id === view.space;
    const state: RowState = { active: onScreen && isActive(entry, view), takesDrops: onScreen };
    const row: HTMLButtonElement = navRow(entry, state, () => {
      actions.go(entry.folder, entry.target);
    });
    row.addEventListener("contextmenu", (event: MouseEvent) => {
      actions.menu(entry.folder, event.clientX, event.clientY);
    });
    return row;
  });
  required("shared-nav", HTMLElement).replaceChildren(...rows);
}

/** The folders on the way to the one on screen, so the tree reveals it. */
function expandedFolders(view: SidebarView): Set<NodeId> {
  return new Set(ancestry(view.byId, view.location).map((folder: FolderNode) => folder.id));
}

function isActive(entry: NavEntry, view: SidebarView): boolean {
  return !view.searching && entry.target === view.location;
}

interface RowState {
  readonly active: boolean;
  readonly takesDrops: boolean;
}

function navRow(
  entry: NavEntry,
  { active, takesDrops }: RowState,
  go: () => void,
): HTMLButtonElement {
  const row: HTMLButtonElement = button("nav-row folder-row", "", go);
  row.classList.toggle("is-active", active);
  if (active) row.setAttribute("aria-current", "page");
  row.style.setProperty("--depth", String(entry.depth));
  if (takesDrops) row.dataset["location"] = entry.target ?? ROOT_LOCATION;
  row.title = visibleText(entry.label);
  row.append(icon(entry.icon), nameElement("span", "nav-label", entry.label));
  if (entry.count !== undefined && entry.count > 0) {
    row.append(element("span", "nav-count", entry.count.toLocaleString("en-US")));
  }
  return row;
}
