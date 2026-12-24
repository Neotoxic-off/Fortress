import {
  createFolder,
  downloadUrl,
  fetchNodes,
  moveNodes,
  pickPaths,
  purgeNodes,
  renameNode,
  restoreNodes,
  showOnly,
  trashNodes,
} from "./api.js";
import type { BrowserControl, BrowserServices } from "./contracts.js";
import {
  chooseDestination,
  confirmDelete,
  confirmExport,
  confirmShowOnly,
  type Destination,
  exportCleansPhotos,
} from "./dialogs.js";
import { cloneTemplate, element, isTyping, nameNodes, required } from "./dom.js";
import { canDrop, PointerDrag, type DragItems, type DropSpot } from "./drag.js";
import {
  createTile,
  editTileName,
  forgetTiles,
  setSelected,
  tileIdAt,
  tileMeta,
  tileSignature,
  type ViewMode,
} from "./grid.js";
import { closeMenu, itemButton, openMenu, type MenuItem } from "./menu.js";
import {
  ancestry,
  childCounts,
  childrenOf,
  clickSelection,
  describeItems,
  EMPTY_SELECTION,
  fileKind,
  type FileKind,
  type FileNode,
  type FolderNode,
  formatCount,
  groupByParent,
  indexById,
  isFile,
  isPreviewable,
  liveNodes,
  type Location,
  type NodeId,
  outermost,
  PHOTOS,
  retainSelection,
  searchNodes,
  selectAll,
  type Selection,
  selectOnly,
  shortcutName,
  TRASH,
  trashItems,
  type VaultNode,
  visibleText,
} from "./model.js";
import {
  columnCount,
  keyMove,
  type KeyMove,
  selectionAfterKey,
  targetIndex,
  type TilePosition,
  verticalNeighbor,
} from "./navigation.js";
import type { BrowserCommand, PaletteHost, PaletteView } from "./palette.js";
import {
  DEFAULT_GROUPING,
  isPhoto,
  photoCount,
  photoSections,
  photoTimeline,
  PHOTO_GROUPINGS,
  PHOTOS_NAME,
  type PhotoGrouping,
  type PhotoSection,
} from "./photos.js";
import { preferences, updatePreferences } from "./preferences.js";
import { confirmIdentity } from "./reauth.js";
import { renderSidebar, ROOT_NAME, rowLocation, type SidebarView, TRASH_NAME } from "./sidebar.js";
import {
  ariaSort,
  DEFAULT_SORT,
  nextSort,
  previewableFiles,
  SORT_DIRECTIONS,
  SORT_KEYS,
  SORT_LABELS,
  sortKeyNamed,
  sortNodes,
  type SortDirection,
  type SortKey,
  type SortOrder,
} from "./sort.js";
import { forgetThumbnails, retryMissingThumbnails } from "./thumbs.js";
import { reportError, showToast, TOAST_MILLISECONDS } from "./toast.js";
import { UndoSlot } from "./undo.js";

export interface EmptyCopy {
  readonly title: string;
  readonly detail: string;
}

export interface Heading {
  readonly name: string;
  readonly detail: string;
}

export interface ItemsView {
  /** Everything in the vault, the Trash included. */
  readonly nodes: readonly VaultNode[];
  readonly location: Location;
  readonly query: string;
}

export interface HeadingView {
  readonly location: Location;
  readonly query: string;
  readonly items: readonly VaultNode[];
  readonly byId: ReadonlyMap<NodeId, VaultNode>;
}

interface BrowserElements {
  readonly grid: HTMLElement;
  readonly emptyState: HTMLElement;
  readonly emptyTitle: HTMLElement;
  readonly emptyDetail: HTMLElement;
  readonly back: HTMLButtonElement;
  readonly forward: HTMLButtonElement;
  readonly locationName: HTMLElement;
  readonly locationDetail: HTMLElement;
  readonly search: HTMLInputElement;
  readonly viewGrid: HTMLButtonElement;
  readonly viewList: HTMLButtonElement;
  readonly newFolder: HTMLButtonElement;
  readonly importButton: HTMLButtonElement;
  readonly emptyTrash: HTMLButtonElement;
  readonly lock: HTMLButtonElement;
  readonly actionBar: HTMLElement;
  readonly selectionCount: HTMLElement;
  readonly selectionActions: HTMLElement;
  readonly selectionClear: HTMLButtonElement;
  readonly listHeader: HTMLElement;
  readonly sortButton: HTMLButtonElement;
  readonly photoGrouping: HTMLElement;
}

type ImportMode = "files" | "folders";

/** An action the toast after it can take back. */
interface Undo {
  readonly run: () => Promise<void>;
  /** Removes the toast offering it. */
  readonly dismiss: () => void;
}

/** Where items were before a move, by their parent then. */
type Origins = ReadonlyMap<NodeId | null, readonly VaultNode[]>;

/** Keys a focused button handles itself. */
const BUTTON_KEYS: ReadonlySet<string> = new Set(["Enter", " "]);
const UNDO_LABEL: string = "Undo";

const NEW_FOLDER_NAME: string = "untitled folder";
const MENU_GAP: number = 6;

const FOLDER_EMPTY: EmptyCopy = {
  title: "This folder is empty",
  detail: "Drop files and folders here, or use Import. Originals are moved into the vault.",
};

const TRASH_EMPTY: EmptyCopy = {
  title: "The Trash is empty",
  detail: "Deleted items wait here until you delete them permanently.",
};

const PHOTOS_EMPTY: EmptyCopy = {
  title: "No photos or videos",
  detail: "Photos and videos you import show up here, newest first.",
};

/** Vertical arrows in Photos: rows there are cut short by the section headers. */
const VERTICAL_KEYS: Readonly<Record<string, boolean>> = { ArrowUp: false, ArrowDown: true };

export const TRASH_LABEL: string = "Move to Trash";

/**
 * Search and folders show only what is outside the Trash; the Trash shows what was moved there.
 * Photos shows its timeline, which a query filters by name instead of searching the vault.
 */
export function visibleItems(view: ItemsView): VaultNode[] {
  if (view.location === PHOTOS) return photoTimeline(view.nodes, view.query);
  if (view.query.trim() !== "") return searchNodes(liveNodes(view.nodes), view.query);
  if (view.location === TRASH) return trashItems(view.nodes);
  return childrenOf(liveNodes(view.nodes), view.location);
}

/** Toolbar title and subtitle for what is on screen. */
export function locationHeading(view: HeadingView): Heading {
  const query: string = view.query.trim();
  const results: string = `${formatCount(view.items.length, "result")} for “${query}”`;
  if (view.location === PHOTOS) {
    return {
      name: PHOTOS_NAME,
      detail: query === "" ? photoCount(view.items.filter(isFile)) : results,
    };
  }
  if (query !== "") return { name: "Search", detail: results };
  const summary: string = describeItems(view.items);
  if (view.location === TRASH) return { name: TRASH_NAME, detail: summary };
  const chain: FolderNode[] = ancestry(view.byId, view.location);
  const folder: FolderNode | undefined = chain.pop();
  if (folder === undefined) return { name: ROOT_NAME, detail: summary };
  const names: string[] = chain.map((parent: FolderNode) => visibleText(parent.name));
  const path: string = [ROOT_NAME, ...names].join(" › ");
  return { name: folder.name, detail: `${path} · ${summary}` };
}

export function emptyCopy(query: string, location: Location): EmptyCopy {
  const needle: string = query.trim();
  if (location === PHOTOS && needle !== "") {
    return { title: "No results", detail: `No photo or video name matches “${needle}”.` };
  }
  if (needle !== "") {
    return { title: "No results", detail: `Nothing in your vault matches “${needle}”.` };
  }
  if (location === PHOTOS) return PHOTOS_EMPTY;
  return location === TRASH ? TRASH_EMPTY : FOLDER_EMPTY;
}

/** A section of the Photos timeline: its header, sticky while it scrolls; its tiles follow. */
function sectionGroup(section: PhotoSection): HTMLElement {
  const group: HTMLDivElement = element("div", "photo-section");
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", section.label);
  const header: HTMLDivElement = element("div", "photo-header");
  header.setAttribute("aria-hidden", "true");
  header.append(
    element("span", "photo-title", section.label),
    element("span", "photo-count", photoCount(section.files)),
  );
  group.append(header);
  return group;
}

/**
 * Inserts `child`, moving it when it is already on screen: a tile taken off the page and put
 * back would fade its picture in again.
 */
function insertKept(parent: Element, child: Element, before: Element | null): void {
  if (child.isConnected) parent.moveBefore(child, before);
  else parent.insertBefore(child, before);
}

/** Makes `children` the children of `parent`, in order, touching only those out of place. */
function placeChildren(parent: Element, children: readonly Element[]): void {
  children.forEach((child: Element, index: number) => {
    const at: Element | null = parent.children.item(index);
    if (child !== at) insertKept(parent, child, at);
  });
  while (parent.children.length > children.length) parent.lastElementChild?.remove();
}

/** Cross-fades the page while `update` changes it, where the engine has view transitions. */
function crossFade(update: () => void): void {
  if (!("startViewTransition" in document)) {
    update();
    return;
  }
  void document.startViewTransition(update).finished.catch(reportError);
}

/** "“beach.jpg”" for one item, "3 items" for more. */
function itemsName(nodes: readonly VaultNode[]): string {
  const [only]: readonly VaultNode[] = nodes;
  return nodes.length === 1 && only !== undefined
    ? `“${visibleText(only.name)}”`
    : formatCount(nodes.length, "item");
}

export function deleteQuestion(nodes: readonly VaultNode[]): string {
  return `Delete ${itemsName(nodes)} permanently?`;
}

export function emptyTrashQuestion(count: number): string {
  return `Permanently delete ${formatCount(count, "item")} in the Trash?`;
}

export function exportQuestion(nodes: readonly VaultNode[]): string {
  return `Export ${itemsName(nodes)}?`;
}

export function movedToTrashMessage(count: number): string {
  return `Moved ${formatCount(count, "item")} to Trash`;
}

export function putBackMessage(count: number): string {
  return `Put back ${formatCount(count, "item")}`;
}

/** "Moved “beach.jpg” to “Trips”". */
export function movedMessage(nodes: readonly VaultNode[], folder: string): string {
  return `Moved ${itemsName(nodes)} to “${visibleText(folder)}”`;
}

/** What the label under the pointer says while items are dragged. */
export function dragLabel(nodes: readonly VaultNode[]): string {
  const [only]: readonly VaultNode[] = nodes;
  return nodes.length === 1 && only !== undefined
    ? visibleText(only.name)
    : formatCount(nodes.length, "item");
}

export function moveTitle(nodes: readonly VaultNode[]): string {
  const [only]: readonly VaultNode[] = nodes;
  if (nodes.length === 1 && only !== undefined) return `Move “${visibleText(only.name)}”`;
  return `Move ${formatCount(nodes.length, "Item")}`;
}

export function selectionLabel(count: number): string {
  return `${formatCount(count, "item")} selected`;
}

function attempt(work: Promise<void>): void {
  void work.catch(reportError);
}

/** A download leaves a decrypted copy on disk, so the user confirms it is them first. */
function download(file: FileNode): void {
  attempt(downloadConfirmed(file));
}

async function downloadConfirmed(file: FileNode): Promise<void> {
  if (!(await confirmIdentity())) return;
  const link: HTMLAnchorElement = element("a");
  link.href = downloadUrl(file.id);
  link.download = file.name;
  link.click();
}

/** Named and with a tooltip, because a narrow window shows only its icon. */
function actionButton(item: MenuItem): HTMLButtonElement {
  const created: HTMLButtonElement = itemButton(item, "action-button", item.run);
  created.ariaLabel = item.label;
  created.title = item.hint === undefined ? item.label : `${item.label}\n${item.hint}`;
  return created;
}

function findElements(): BrowserElements {
  return {
    grid: required("grid", HTMLElement),
    emptyState: required("empty-state", HTMLElement),
    emptyTitle: required("empty-title", HTMLElement),
    emptyDetail: required("empty-detail", HTMLElement),
    back: required("nav-back", HTMLButtonElement),
    forward: required("nav-forward", HTMLButtonElement),
    locationName: required("location-name", HTMLElement),
    locationDetail: required("location-detail", HTMLElement),
    search: required("search", HTMLInputElement),
    viewGrid: required("view-grid", HTMLButtonElement),
    viewList: required("view-list", HTMLButtonElement),
    newFolder: required("new-folder", HTMLButtonElement),
    importButton: required("import-button", HTMLButtonElement),
    emptyTrash: required("empty-trash", HTMLButtonElement),
    lock: required("lock-button", HTMLButtonElement),
    actionBar: required("action-bar", HTMLElement),
    selectionCount: required("selection-count", HTMLElement),
    selectionActions: required("selection-actions", HTMLElement),
    selectionClear: required("selection-clear", HTMLButtonElement),
    listHeader: required("list-header", HTMLElement),
    sortButton: required("sort-button", HTMLButtonElement),
    photoGrouping: required("photo-grouping", HTMLElement),
  };
}

export class Browser implements BrowserControl, PaletteHost {
  private readonly services: BrowserServices;
  private readonly elements: BrowserElements;
  private readonly tiles: Map<NodeId, HTMLElement> = new Map<NodeId, HTMLElement>();
  private readonly undoSlot: UndoSlot<Undo> = new UndoSlot<Undo>(() => Date.now());
  private readonly backStack: Location[] = [];
  private readonly forwardStack: Location[] = [];
  /** Everything in the vault, the Trash included. */
  private nodes: readonly VaultNode[] = [];
  /** What is outside the Trash. */
  private live: readonly VaultNode[] = [];
  private byId: ReadonlyMap<NodeId, VaultNode> = new Map();
  private childCount: ReadonlyMap<NodeId, number> = new Map();
  private location: Location = null;
  private query: string = "";
  /** The frame that will render the search typed, while one is pending. */
  private searchFrame: number | null = null;
  private selection: Selection = EMPTY_SELECTION;
  private items: readonly VaultNode[] = [];
  /** The item arrow keys move from, marked with a focus ring. */
  private active: NodeId | null = null;
  private sort: SortOrder = DEFAULT_SORT;
  private grouping: PhotoGrouping = DEFAULT_GROUPING;
  /** The Photos timeline cut under its headers; empty everywhere else. */
  private sections: readonly PhotoSection[] = [];
  private readonly shortcuts: Readonly<Record<string, () => void>> = {
    "mod+a": (): void => {
      this.select(selectAll(this.order()));
    },
    escape: (): void => {
      this.escape();
    },
    delete: (): void => {
      attempt(this.deleteSelection());
    },
    backspace: (): void => {
      this.travel(this.backStack, this.forwardStack);
    },
    " ": (): void => {
      this.quickLook();
    },
    "mod+ ": (): void => {
      this.toggleActive();
    },
    "mod+z": (): void => {
      this.undo();
    },
    f2: (): void => {
      this.renameSelection();
    },
    enter: (): void => {
      this.openSelection();
    },
    "alt+arrowleft": (): void => {
      this.travel(this.backStack, this.forwardStack);
    },
    "alt+arrowright": (): void => {
      this.travel(this.forwardStack, this.backStack);
    },
    "mod+shift+n": (): void => {
      attempt(this.newFolder());
    },
    "mod+f": (): void => {
      this.elements.search.focus();
      this.elements.search.select();
    },
  };
  private readonly commands: Readonly<Record<BrowserCommand, () => void>> = {
    "new-folder": (): void => {
      attempt(this.newFolder());
    },
    "import-files": (): void => {
      this.pickAndImport("files");
    },
    "import-folders": (): void => {
      this.pickAndImport("folders");
    },
    export: (): void => {
      attempt(this.exportSelection());
    },
    "view-grid": (): void => {
      this.setViewMode("grid");
    },
    "view-list": (): void => {
      this.setViewMode("list");
    },
    photos: (): void => {
      this.goTo(PHOTOS);
    },
  };

  public constructor(services: BrowserServices) {
    this.services = services;
    this.elements = findElements();
    this.elements.emptyState
      .querySelector("[data-folder-art]")
      ?.replaceChildren(cloneTemplate("tpl-folder-art"));
    this.wireToolbar();
    this.wireViewToggle();
    this.wireGrid();
    this.wireSort();
    this.wireGrouping();
    this.wireDrag();
    this.elements.selectionClear.addEventListener("click", () => {
      this.select(EMPTY_SELECTION);
    });
  }

  public async reload(): Promise<void> {
    this.showViewMode(preferences().viewMode);
    this.sort = preferences().sort;
    this.setNodes(await fetchNodes());
    this.render();
  }

  /** Like `reload`, after files arrived: those without a preview get another chance at one. */
  public async reloadArrivals(): Promise<void> {
    retryMissingThumbnails();
    for (const tile of this.tiles.values()) {
      if (tile.querySelector(".no-thumb") !== null) delete tile.dataset["signature"];
    }
    await this.reload();
  }

  public reset(): void {
    closeMenu();
    for (const dialog of document.querySelectorAll<HTMLDialogElement>("dialog[open]")) {
      dialog.close();
    }
    forgetThumbnails();
    this.setNodes([]);
    this.location = null;
    this.backStack.length = 0;
    this.forwardStack.length = 0;
    this.setQuery("");
    this.selection = EMPTY_SELECTION;
    this.active = null;
    this.dropUndo();
    this.render();
  }

  public handleKey(event: KeyboardEvent): void {
    if (isTyping(event.target)) return;
    // Enter or Space on a focused button presses it instead of acting on the selection.
    if (BUTTON_KEYS.has(event.key) && event.target instanceof HTMLButtonElement) return;
    if (this.moveActive(event)) return;
    const action: (() => void) | undefined = this.shortcuts[shortcutName(event)];
    if (action === undefined) return;
    event.preventDefault();
    action();
  }

  public dropTargetName(): string {
    return this.folderName(this.targetFolder());
  }

  public importPaths(paths: readonly string[]): void {
    attempt(this.services.imports.start(this.targetFolder(), paths));
  }

  public paletteView(): PaletteView {
    return {
      nodes: this.live,
      canExport: !this.inTrash() && this.selection.ids.size > 0,
      hasPhotos: this.live.some(isPhoto),
      viewMode: this.elements.grid.classList.contains("is-list") ? "list" : "grid",
    };
  }

  public runCommand(command: BrowserCommand): void {
    this.commands[command]();
  }

  /** A folder opens; a file opens from its folder, as a double-click there would. */
  public reveal(id: NodeId): void {
    const node: VaultNode | undefined = this.byId.get(id);
    if (node === undefined) return;
    if (isFile(node)) {
      this.navigate(node.parent);
      this.select(selectOnly(node.id));
      this.markActive(node.id);
    }
    this.open(node);
  }

  private wireToolbar(): void {
    const { back, forward, search, newFolder, importButton, lock }: BrowserElements = this.elements;
    back.addEventListener("click", () => {
      this.travel(this.backStack, this.forwardStack);
    });
    forward.addEventListener("click", () => {
      this.travel(this.forwardStack, this.backStack);
    });
    // Fast typing renders once a frame, with the text typed by then.
    search.addEventListener("input", () => {
      this.searchFrame ??= requestAnimationFrame(() => {
        this.search(search.value);
      });
    });
    search.addEventListener("keydown", (event: KeyboardEvent) => {
      this.onSearchKey(event);
    });
    newFolder.addEventListener("click", () => {
      attempt(this.newFolder());
    });
    importButton.addEventListener("click", () => {
      const box: DOMRect = importButton.getBoundingClientRect();
      openMenu(this.importItems(), box.left, box.bottom + MENU_GAP);
    });
    lock.addEventListener("click", () => {
      this.services.onLock();
    });
    this.elements.emptyTrash.addEventListener("click", () => {
      attempt(this.emptyTrash());
    });
  }

  private wireViewToggle(): void {
    const { viewGrid, viewList }: BrowserElements = this.elements;
    viewGrid.addEventListener("click", () => {
      this.setViewMode("grid");
    });
    viewList.addEventListener("click", () => {
      this.setViewMode("list");
    });
  }

  private setViewMode(mode: ViewMode): void {
    crossFade(() => {
      this.showViewMode(mode);
    });
    attempt(updatePreferences({ viewMode: mode }));
  }

  /** Both views share the same tiles: CSS lays them out as rows under `.is-list`. */
  private showViewMode(mode: ViewMode): void {
    const { grid, viewGrid, viewList }: BrowserElements = this.elements;
    grid.classList.toggle("is-list", mode === "list");
    this.elements.listHeader.hidden = mode !== "list";
    viewGrid.setAttribute("aria-pressed", String(mode === "grid"));
    viewList.setAttribute("aria-pressed", String(mode === "list"));
  }

  private wireGrid(): void {
    const { grid }: BrowserElements = this.elements;
    grid.addEventListener("click", (event: MouseEvent) => {
      this.onGridClick(event);
    });
    grid.addEventListener("dblclick", (event: MouseEvent) => {
      this.onGridOpen(event);
    });
    grid.addEventListener("contextmenu", (event: MouseEvent) => {
      this.onContextMenu(event);
    });
    // The focus ring on the active item is for the keyboard; the pointer hides it.
    grid.addEventListener("pointerdown", () => {
      grid.classList.remove("is-keyboard");
    });
  }

  private wireSort(): void {
    const { listHeader, sortButton }: BrowserElements = this.elements;
    for (const column of listHeader.querySelectorAll<HTMLElement>("[data-sort-key]")) {
      const key: SortKey | undefined = sortKeyNamed(column.dataset["sortKey"]);
      column.querySelector("button")?.addEventListener("click", () => {
        if (key !== undefined) this.setSort(nextSort(this.sort, key));
      });
    }
    sortButton.addEventListener("click", () => {
      const box: DOMRect = sortButton.getBoundingClientRect();
      openMenu(this.sortItems(), box.left, box.bottom + MENU_GAP);
    });
  }

  private sortItems(): MenuItem[] {
    const keys: MenuItem[] = SORT_KEYS.map((key: SortKey) =>
      this.sortItem(SORT_LABELS[key], key === this.sort.key, { ...this.sort, key }),
    );
    const directions: MenuItem[] = SORT_DIRECTIONS.map((direction: SortDirection) =>
      this.sortItem(SORT_LABELS[direction], direction === this.sort.direction, {
        ...this.sort,
        direction,
      }),
    );
    return [...keys, ...directions];
  }

  private sortItem(label: string, checked: boolean, order: SortOrder): MenuItem {
    return {
      label,
      icon: "check",
      checked,
      run: (): void => {
        this.setSort(order);
      },
    };
  }

  private setSort(order: SortOrder): void {
    this.sort = order;
    this.render();
    attempt(updatePreferences({ sort: order }));
  }

  /** Photos keeps its own order, the date, so its columns do not sort. */
  private renderSortHeader(): void {
    const photos: boolean = this.location === PHOTOS;
    this.elements.sortButton.hidden = photos;
    for (const column of this.elements.listHeader.querySelectorAll<HTMLElement>(
      "[data-sort-key]",
    )) {
      const key: SortKey | undefined = sortKeyNamed(column.dataset["sortKey"]);
      const sorted: string = key === undefined || photos ? "none" : ariaSort(this.sort, key);
      column.setAttribute("aria-sort", sorted);
      const button: HTMLButtonElement | null = column.querySelector("button");
      if (button !== null) button.disabled = photos;
    }
  }

  private wireGrouping(): void {
    for (const button of this.elements.photoGrouping.querySelectorAll<HTMLButtonElement>(
      "[data-grouping]",
    )) {
      const grouping: PhotoGrouping | undefined = PHOTO_GROUPINGS.find((name: PhotoGrouping) => {
        return name === button.dataset["grouping"];
      });
      button.addEventListener("click", () => {
        if (grouping === undefined) return;
        this.grouping = grouping;
        this.render();
      });
    }
  }

  private renderGrouping(): void {
    const { photoGrouping }: BrowserElements = this.elements;
    photoGrouping.hidden = this.location !== PHOTOS;
    for (const button of photoGrouping.querySelectorAll<HTMLElement>("[data-grouping]")) {
      button.setAttribute("aria-pressed", String(button.dataset["grouping"] === this.grouping));
    }
  }

  private wireDrag(): void {
    new PointerDrag(this.elements.grid, {
      start: (id: NodeId): DragItems | null => this.dragStart(id),
      spotAt: (target: Element, moving: ReadonlySet<NodeId>): DropSpot | null =>
        this.dropSpot(target, moving),
      drop: (ids: ReadonlySet<NodeId>, location: Location): void => {
        this.dropOn(ids, location);
      },
    });
  }

  /** A drag carries the selection, or only the item it starts on when that is not selected. */
  private dragStart(id: NodeId): DragItems | null {
    if (this.inTrash()) return null;
    if (!this.selection.ids.has(id)) this.select(selectOnly(id));
    const nodes: VaultNode[] = this.selectedNodes();
    return { ids: new Set(nodes.map((node: VaultNode) => node.id)), label: dragLabel(nodes) };
  }

  private dropSpot(target: Element, moving: ReadonlySet<NodeId>): DropSpot | null {
    const spot: DropSpot | null = this.spotUnder(target);
    if (spot === null) return null;
    return canDrop({ nodes: this.live, moving, target: spot.location }) ? spot : null;
  }

  /** A folder tile in the grid, or a row of the sidebar. */
  private spotUnder(target: Element): DropSpot | null {
    const row: HTMLElement | null = target.closest<HTMLElement>(".folder-row");
    const location: Location | undefined =
      row === null ? undefined : rowLocation(row.dataset["location"]);
    if (row !== null && location !== undefined) return { element: row, location };
    const id: NodeId | null = tileIdAt(target);
    const tile: HTMLElement | undefined = id === null ? undefined : this.tiles.get(id);
    if (id === null || tile === undefined || this.byId.get(id)?.kind !== "folder") return null;
    return { element: tile, location: id };
  }

  private dropOn(ids: ReadonlySet<NodeId>, location: Location): void {
    if (location === TRASH) {
      attempt(this.trash([...ids]));
      return;
    }
    const nodes: VaultNode[] = this.live.filter((node: VaultNode) => ids.has(node.id));
    attempt(this.move(nodes, location));
  }

  /** Lookups cover only what is outside the Trash, so trashed items never open or rename. */
  private setNodes(nodes: readonly VaultNode[]): void {
    this.nodes = nodes;
    this.live = liveNodes(nodes);
    this.byId = indexById(this.live);
    this.childCount = childCounts(nodes);
  }

  /** A query searches the whole vault, except in Photos, where it filters the timeline. */
  private searching(): boolean {
    return this.query.trim() !== "" && this.location !== PHOTOS;
  }

  /** True while the Trash is on screen, not a search. */
  private inTrash(): boolean {
    return this.location === TRASH && !this.searching();
  }

  /** The folder new items go into: the one on screen, or the root elsewhere. */
  private targetFolder(): NodeId | null {
    const elsewhere: boolean =
      this.searching() || this.location === TRASH || this.location === PHOTOS;
    return elsewhere ? null : this.location;
  }

  private folderName(id: NodeId | null): string {
    return id === null ? ROOT_NAME : (this.byId.get(id)?.name ?? ROOT_NAME);
  }

  private exists(location: Location): boolean {
    if (location === null || location === TRASH || location === PHOTOS) return true;
    return this.byId.get(location)?.kind === "folder";
  }

  private order(): NodeId[] {
    return this.items.map((node: VaultNode) => node.id);
  }

  private selectedNodes(): VaultNode[] {
    return this.items.filter((node: VaultNode) => this.selection.ids.has(node.id));
  }

  private selectedIds(): NodeId[] {
    return this.selectedNodes().map((node: VaultNode) => node.id);
  }

  private render(): void {
    if (!this.exists(this.location)) this.location = null;
    const visible: VaultNode[] = visibleItems({
      nodes: this.nodes,
      location: this.location,
      query: this.query,
    });
    const photos: boolean = this.location === PHOTOS;
    this.items = photos ? visible : sortNodes(visible, this.sort);
    this.sections = photos ? photoSections(visible.filter(isFile), this.grouping) : [];
    this.selection = retainSelection(this.selection, this.order());
    this.renderSidebar();
    this.renderSortHeader();
    this.renderGrouping();
    this.renderToolbar();
    this.renderGrid();
    this.renderActionBar();
  }

  private renderSidebar(): void {
    const view: SidebarView = {
      nodes: this.nodes,
      byId: this.byId,
      location: this.location,
      searching: this.searching(),
    };
    renderSidebar(view, (location: Location) => {
      this.goTo(location);
    });
  }

  private renderToolbar(): void {
    const { back, forward, locationName, locationDetail, emptyTrash }: BrowserElements =
      this.elements;
    const { newFolder, importButton }: BrowserElements = this.elements;
    const heading: Heading = locationHeading({
      location: this.location,
      query: this.query,
      items: this.items,
      byId: this.byId,
    });
    back.disabled = this.backStack.length === 0;
    forward.disabled = this.forwardStack.length === 0;
    locationName.replaceChildren(...nameNodes(heading.name));
    locationDetail.textContent = heading.detail;
    const trash: boolean = this.inTrash();
    emptyTrash.hidden = !trash;
    emptyTrash.disabled = this.items.length === 0;
    newFolder.hidden = trash;
    importButton.hidden = trash;
  }

  private renderGrid(): void {
    const previous: Map<NodeId, HTMLElement> = new Map(this.tiles);
    this.tiles.clear();
    const now: Date = new Date();
    const { grid }: BrowserElements = this.elements;
    if (this.sections.length === 0) {
      placeChildren(
        grid,
        this.items.map((node: VaultNode) => this.renderTile(node, now, previous)),
      );
    } else {
      const groups: HTMLElement[] = this.sections.map((section: PhotoSection) => {
        const group: HTMLElement = sectionGroup(section);
        // On the page first, so the tiles kept move into it without being taken off.
        grid.append(group);
        for (const file of section.files) {
          insertKept(group, this.renderTile(file, now, previous), null);
        }
        return group;
      });
      placeChildren(grid, groups);
    }
    const kept: Set<HTMLElement> = new Set(this.tiles.values());
    forgetTiles([...previous.values()].filter((tile: HTMLElement) => !kept.has(tile)));
    if (this.active !== null && !this.tiles.has(this.active)) this.active = null;
    this.markActive(this.active);
    const { emptyState, emptyTitle, emptyDetail }: BrowserElements = this.elements;
    const copy: EmptyCopy = emptyCopy(this.query, this.location);
    emptyState.hidden = this.items.length > 0;
    emptyTitle.textContent = copy.title;
    emptyDetail.textContent = copy.detail;
  }

  /** Keeps the tile already shown for `node` when it would look the same, else makes one. */
  private renderTile(
    node: VaultNode,
    now: Date,
    shown: ReadonlyMap<NodeId, HTMLElement>,
  ): HTMLElement {
    const meta: string = tileMeta(node, this.childCount.get(node.id) ?? 0);
    const signature: string = tileSignature(node, meta, now);
    const old: HTMLElement | undefined = shown.get(node.id);
    const tile: HTMLElement =
      old?.dataset["signature"] === signature ? old : createTile(node, meta, now);
    tile.dataset["signature"] = signature;
    setSelected(tile, this.selection.ids.has(node.id));
    this.tiles.set(node.id, tile);
    return tile;
  }

  private renderActionBar(): void {
    const { actionBar, selectionCount, selectionActions }: BrowserElements = this.elements;
    const count: number = this.selection.ids.size;
    actionBar.hidden = count === 0;
    // An emptied bar would shrink while it fades out: it keeps its last buttons instead.
    if (count === 0) return;
    selectionCount.textContent = selectionLabel(count);
    selectionActions.replaceChildren(...this.itemMenu().map(actionButton));
  }

  /** Changes the selection by repainting only the tiles whose state changed. */
  private select(next: Selection): void {
    for (const id of this.selection.ids) {
      if (!next.ids.has(id)) this.paint(id, false);
    }
    for (const id of next.ids) this.paint(id, true);
    this.selection = next;
    this.renderActionBar();
  }

  private paint(id: NodeId, selected: boolean): void {
    const tile: HTMLElement | undefined = this.tiles.get(id);
    if (tile !== undefined) setSelected(tile, selected);
  }

  /** Arrows, Home and End move the active item; true when the key was one of them. */
  private moveActive(event: KeyboardEvent): boolean {
    const { grid }: BrowserElements = this.elements;
    if (event.altKey || (event.target !== grid && event.target !== document.body)) return false;
    const index: number | null = this.keyTarget(event.key);
    const target: VaultNode | undefined = index === null ? undefined : this.items[index];
    if (target === undefined) return false;
    event.preventDefault();
    const move: KeyMove = keyMove(event);
    const order: NodeId[] = this.order();
    this.select(selectionAfterKey({ selection: this.selection, order, target: target.id, move }));
    this.setActive(target.id);
    return true;
  }

  /** The index `key` moves the active item to; null when it does not navigate. */
  private keyTarget(key: string): number | null {
    const index: number = this.items.findIndex((node: VaultNode) => node.id === this.active);
    const list: boolean = this.elements.grid.classList.contains("is-list");
    const down: boolean | undefined = VERTICAL_KEYS[key];
    if (this.sections.length > 0 && !list && down !== undefined && index >= 0) {
      return verticalNeighbor(this.tilePositions(), index, down);
    }
    return targetIndex({ key, index, length: this.items.length, columns: this.columns(), list });
  }

  private tilePositions(): TilePosition[] {
    return this.items.map((node: VaultNode): TilePosition => {
      const tile: HTMLElement | undefined = this.tiles.get(node.id);
      return { top: tile?.offsetTop ?? 0, left: tile?.offsetLeft ?? 0 };
    });
  }

  /** Tiles in the first row: the grid reflows with the window width. */
  private columns(): number {
    if (this.elements.grid.classList.contains("is-list")) return 1;
    return columnCount([...this.tiles.values()].map((tile: HTMLElement) => tile.offsetTop));
  }

  /** Makes `id` the active item from the keyboard: focused, ringed and scrolled into view. */
  private setActive(id: NodeId): void {
    const { grid }: BrowserElements = this.elements;
    this.markActive(id);
    grid.classList.add("is-keyboard");
    if (document.activeElement !== grid) grid.focus({ preventScroll: true });
    this.tiles.get(id)?.scrollIntoView({ block: "nearest" });
  }

  private markActive(id: NodeId | null): void {
    const { grid }: BrowserElements = this.elements;
    if (this.active !== null) this.tiles.get(this.active)?.classList.remove("is-active");
    this.active = id;
    const tile: HTMLElement | undefined = id === null ? undefined : this.tiles.get(id);
    tile?.classList.add("is-active");
    if (tile === undefined) grid.removeAttribute("aria-activedescendant");
    else grid.setAttribute("aria-activedescendant", tile.id);
  }

  /** Ctrl+Space adds or removes the active item, after Ctrl+arrows moved to it. */
  private toggleActive(): void {
    if (this.active === null) return;
    const modifiers: { toggle: boolean; range: boolean } = { toggle: true, range: false };
    this.select(clickSelection(this.selection, this.order(), this.active, modifiers));
  }

  /** Space previews the active file, as Quick Look does; folders and other files stay put. */
  private quickLook(): void {
    const id: NodeId | undefined = this.active ?? this.selectedIds()[0];
    const node: VaultNode | undefined = id === undefined ? undefined : this.byId.get(id);
    if (node === undefined || this.inTrash() || !isFile(node)) return;
    if (isPreviewable(fileKind(node.mime))) this.open(node);
  }

  /** Updates location and search without rendering; true when anything changed. */
  private moveTo(location: Location): boolean {
    const moved: boolean = location !== this.location;
    const searched: boolean = this.query !== "";
    if (moved) {
      this.backStack.push(this.location);
      this.forwardStack.length = 0;
      this.location = location;
    }
    if (!moved && !searched) return false;
    this.setQuery("");
    this.selection = EMPTY_SELECTION;
    this.elements.grid.scrollTop = 0;
    return true;
  }

  private navigate(location: Location): void {
    if (this.moveTo(location)) this.render();
  }

  /** Navigates with a cross-fade; the move happens a frame later, once the old page is captured. */
  private goTo(location: Location): void {
    crossFade(() => {
      this.navigate(location);
    });
  }

  private travel(from: Location[], to: Location[]): void {
    if (from.length === 0) return;
    crossFade(() => {
      const next: Location | undefined = from.pop();
      if (next === undefined) return;
      to.push(this.location);
      this.location = next;
      this.setQuery("");
      this.selection = EMPTY_SELECTION;
      this.elements.grid.scrollTop = 0;
      this.render();
    });
  }

  private setQuery(query: string): void {
    this.query = query;
    if (this.elements.search.value !== query) this.elements.search.value = query;
  }

  private search(query: string): void {
    if (this.searchFrame !== null) cancelAnimationFrame(this.searchFrame);
    this.searchFrame = null;
    this.query = query;
    this.selection = EMPTY_SELECTION;
    this.render();
  }

  private onSearchKey(event: KeyboardEvent): void {
    // Enter and Escape act on the text typed, even before a frame drew it.
    if (this.searchFrame !== null && (event.key === "Enter" || event.key === "Escape")) {
      this.search(this.elements.search.value);
    }
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    if (this.elements.search.value === "") {
      this.elements.search.blur();
      return;
    }
    this.setQuery("");
    this.search("");
  }

  private escape(): void {
    if (this.selection.ids.size > 0) {
      this.select(EMPTY_SELECTION);
      return;
    }
    if (this.query === "") return;
    this.setQuery("");
    this.search("");
  }

  private onGridClick(event: MouseEvent): void {
    if (isTyping(event.target)) return;
    const id: NodeId | null = tileIdAt(event.target);
    if (id === null) {
      this.select(EMPTY_SELECTION);
      return;
    }
    const modifiers: { toggle: boolean; range: boolean } = {
      toggle: event.ctrlKey || event.metaKey,
      range: event.shiftKey,
    };
    this.select(clickSelection(this.selection, this.order(), id, modifiers));
    this.markActive(id);
  }

  private onGridOpen(event: MouseEvent): void {
    if (isTyping(event.target)) return;
    const id: NodeId | null = tileIdAt(event.target);
    const node: VaultNode | undefined = id === null ? undefined : this.byId.get(id);
    if (node !== undefined) this.open(node);
  }

  private onContextMenu(event: MouseEvent): void {
    if (isTyping(event.target)) return;
    event.preventDefault();
    const id: NodeId | null = tileIdAt(event.target);
    if (id === null) {
      openMenu(this.backgroundMenu(), event.clientX, event.clientY);
      return;
    }
    if (!this.selection.ids.has(id)) this.select(selectOnly(id));
    openMenu(this.itemMenu(), event.clientX, event.clientY);
  }

  private itemMenu(): MenuItem[] {
    if (this.inTrash()) return this.trashMenu();
    const selected: VaultNode[] = this.selectedNodes();
    const [only]: VaultNode[] = selected;
    return [
      {
        label: "Open",
        icon: "open",
        run: (): void => {
          this.openSelection();
        },
      },
      {
        label: "Show Only These…",
        icon: "eye",
        hint: "Let someone look at the selection and nothing else, until the vault locks",
        run: (): void => {
          attempt(this.showOnlySelection());
        },
      },
      ...this.singleItemActions(selected.length === 1 ? only : undefined),
      {
        label: "Move to…",
        icon: "move",
        run: (): void => {
          attempt(this.moveSelection());
        },
      },
      {
        label: "Export…",
        icon: "export",
        hint: "Write unencrypted copies to a folder you choose",
        run: (): void => {
          attempt(this.exportSelection());
        },
      },
      {
        label: "Share as Package…",
        icon: "package",
        hint: "Seal a copy in one file that opens with a passphrase",
        run: (): void => {
          attempt(this.services.shares.seal(selected.map((node: VaultNode) => node.id)));
        },
      },
      {
        label: TRASH_LABEL,
        icon: "trash",
        danger: true,
        run: (): void => {
          attempt(this.deleteSelection());
        },
      },
    ];
  }

  private trashMenu(): MenuItem[] {
    return [
      {
        label: "Put Back",
        icon: "back",
        run: (): void => {
          attempt(this.restoreSelection());
        },
      },
      {
        label: "Delete Permanently",
        icon: "trash",
        danger: true,
        run: (): void => {
          attempt(this.deleteSelection());
        },
      },
    ];
  }

  private singleItemActions(node: VaultNode | undefined): MenuItem[] {
    if (node === undefined) return [];
    const rename: MenuItem = {
      label: "Rename",
      icon: "rename",
      run: (): void => {
        this.rename(node.id);
      },
    };
    if (node.kind === "folder") return [rename];
    return [
      {
        label: "Download…",
        icon: "download",
        hint: "Save an unencrypted copy outside the vault",
        run: (): void => {
          download(node);
        },
      },
      rename,
    ];
  }

  private backgroundMenu(): MenuItem[] {
    if (this.inTrash()) {
      const emptyTrash: MenuItem = {
        label: "Empty Trash",
        icon: "trash",
        danger: true,
        run: (): void => {
          attempt(this.emptyTrash());
        },
      };
      return this.items.length === 0 ? [] : [emptyTrash];
    }
    const newFolder: MenuItem = {
      label: "New Folder",
      icon: "folder-plus",
      run: (): void => {
        attempt(this.newFolder());
      },
    };
    return [newFolder, ...this.importItems()];
  }

  private importItems(): MenuItem[] {
    return [
      {
        label: "Import Files…",
        icon: "plus",
        run: (): void => {
          this.pickAndImport("files");
        },
      },
      {
        label: "Import Folders…",
        icon: "folder",
        run: (): void => {
          this.pickAndImport("folders");
        },
      },
      {
        label: "Open Share Package…",
        icon: "package",
        run: (): void => {
          attempt(this.services.shares.open());
        },
      },
    ];
  }

  private pickAndImport(mode: ImportMode): void {
    const target: NodeId | null = this.targetFolder();
    attempt(
      pickPaths(mode).then(async (paths: readonly string[]) => {
        if (paths.length > 0) await this.services.imports.start(target, paths);
      }),
    );
  }

  private openSelection(): void {
    if (this.inTrash()) return;
    const [first]: VaultNode[] = this.selectedNodes();
    if (first !== undefined) this.open(first);
  }

  private open(node: VaultNode): void {
    if (node.kind === "folder") {
      this.goTo(node.id);
      return;
    }
    const kind: FileKind = fileKind(node.mime);
    if (!isPreviewable(kind)) {
      download(node);
      return;
    }
    const siblings: FileNode[] = this.items
      .filter(isFile)
      .filter((file: FileNode) => fileKind(file.mime) === kind);
    this.services.viewer.open(siblings, node.id);
  }

  /** The page reloads, so nothing it knew of the rest of the vault stays in memory. */
  private async showOnlySelection(): Promise<void> {
    const files: FileNode[] = previewableFiles(
      this.selectedNodes(),
      groupByParent(this.live),
      this.sort,
    );
    if (files.length === 0) {
      showToast("Nothing in the selection has a preview to show.", "error");
      return;
    }
    // A search can select a folder and a file inside it.
    const ids: NodeId[] = [...new Set(files.map((file: FileNode) => file.id))];
    if (!(await confirmShowOnly(`Show only ${formatCount(ids.length, "file")}?`))) return;
    await showOnly(ids);
    window.location.reload();
  }

  private renameSelection(): void {
    const selected: VaultNode[] = this.selectedNodes();
    const [only]: VaultNode[] = selected;
    if (selected.length === 1 && only !== undefined) this.rename(only.id);
  }

  private rename(id: NodeId): void {
    const tile: HTMLElement | undefined = this.tiles.get(id);
    const node: VaultNode | undefined = this.byId.get(id);
    if (tile === undefined || node === undefined) return;
    tile.scrollIntoView({ block: "nearest" });
    attempt(this.renameFrom(tile, node));
  }

  private async renameFrom(tile: HTMLElement, node: VaultNode): Promise<void> {
    const name: string | null = await editTileName(tile, node.name, isFile(node));
    if (name === null) return;
    try {
      await renameNode(node.id, name);
    } finally {
      await this.reload();
    }
  }

  private async newFolder(): Promise<void> {
    const parent: NodeId | null = this.targetFolder();
    const folder: VaultNode = await createFolder(parent, NEW_FOLDER_NAME);
    this.moveTo(parent);
    this.selection = selectOnly(folder.id);
    await this.reload();
    this.rename(folder.id);
  }

  private async createFolderIn(parent: NodeId | null, name: string): Promise<NodeId> {
    const folder: VaultNode = await createFolder(parent, name);
    await this.reload();
    return folder.id;
  }

  private async moveSelection(): Promise<void> {
    const selected: VaultNode[] = this.selectedNodes();
    if (selected.length === 0) return;
    const moving: Set<NodeId> = new Set(selected.map((node: VaultNode) => node.id));
    const destination: Destination | null = await chooseDestination({
      title: moveTitle(selected),
      nodes: (): readonly VaultNode[] => this.live,
      moving,
      createFolder: (parent: NodeId | null, name: string): Promise<NodeId> =>
        this.createFolderIn(parent, name),
    });
    if (destination === null) return;
    await this.move(selected, destination.parent);
  }

  /** Moves `nodes` into `parent`; the toast after it can move each back where it was. */
  private async move(selected: readonly VaultNode[], parent: NodeId | null): Promise<void> {
    const top: Set<NodeId> = new Set(
      outermost(
        this.live,
        selected.map((node: VaultNode) => node.id),
      ),
    );
    const nodes: VaultNode[] = selected.filter((node: VaultNode) => top.has(node.id));
    if (nodes.length === 0) return;
    await moveNodes(
      nodes.map((node: VaultNode) => node.id),
      parent,
    );
    await this.afterChange();
    const origins: Origins = groupByParent(nodes);
    this.offerUndo(movedMessage(nodes, this.folderName(parent)), () => this.moveBack(origins));
  }

  private async moveBack(origins: Origins): Promise<void> {
    try {
      for (const [parent, nodes] of origins) {
        await moveNodes(
          nodes.map((node: VaultNode) => node.id),
          parent,
        );
      }
    } finally {
      await this.reload();
    }
  }

  /** Shows `message` with an Undo button; Ctrl+Z does the same while the toast is shown. */
  private offerUndo(message: string, run: () => Promise<void>): void {
    // Only the last action can be undone: an older toast would undo the wrong one.
    this.dropUndo();
    const dismiss: () => void = showToast(message, "info", {
      label: UNDO_LABEL,
      run: (): void => {
        this.undo();
      },
    });
    this.undoSlot.offer({ run, dismiss }, TOAST_MILLISECONDS);
  }

  /** After Put Back or a permanent delete, the last Undo no longer describes the vault. */
  private dropUndo(): void {
    this.undoSlot.clear()?.dismiss();
  }

  private undo(): void {
    const undo: Undo | null = this.undoSlot.take();
    if (undo === null) return;
    undo.dismiss();
    attempt(undo.run());
  }

  private async afterChange(): Promise<void> {
    this.select(EMPTY_SELECTION);
    await this.reload();
  }

  /** Moves the selection to the Trash; in the Trash, deletes it for good after asking. */
  private async deleteSelection(): Promise<void> {
    if (this.inTrash()) {
      await this.purgeSelection();
      return;
    }
    await this.trash(this.selectedIds());
  }

  /** Moves `ids` to the Trash; the toast after it can put them back. */
  private async trash(selected: readonly NodeId[]): Promise<void> {
    // Put Back takes only what was moved to the Trash itself, not what was inside it.
    const ids: NodeId[] = outermost(this.live, selected);
    if (ids.length === 0) return;
    await trashNodes(ids);
    await this.afterChange();
    this.offerUndo(movedToTrashMessage(ids.length), async (): Promise<void> => {
      try {
        await restoreNodes(ids);
      } finally {
        await this.reload();
      }
    });
  }

  private async restoreSelection(): Promise<void> {
    const ids: NodeId[] = this.selectedIds();
    if (ids.length === 0) return;
    await restoreNodes(ids);
    this.dropUndo();
    await this.afterChange();
    showToast(putBackMessage(ids.length));
  }

  private async purgeSelection(): Promise<void> {
    const selected: VaultNode[] = this.selectedNodes();
    if (selected.length === 0) return;
    if (!(await confirmDelete(deleteQuestion(selected)))) return;
    await purgeNodes(selected.map((node: VaultNode) => node.id));
    this.dropUndo();
    await this.afterChange();
  }

  private async emptyTrash(): Promise<void> {
    const trashed: VaultNode[] = trashItems(this.nodes);
    if (trashed.length === 0) return;
    if (!(await confirmDelete(emptyTrashQuestion(trashed.length)))) return;
    await purgeNodes(trashed.map((node: VaultNode) => node.id));
    this.dropUndo();
    await this.afterChange();
  }

  /** Warns, lets the user pick a folder in a native dialog, then exports into it. */
  private async exportSelection(): Promise<void> {
    const selected: VaultNode[] = this.selectedNodes();
    if (selected.length === 0) return;
    if (!(await confirmExport(exportQuestion(selected)))) return;
    const cleanPhotos: boolean = exportCleansPhotos();
    const [destination]: string[] = await pickPaths("export");
    if (destination === undefined) return;
    await this.services.exports.start(
      selected.map((node: VaultNode) => node.id),
      destination,
      cleanPhotos,
    );
  }
}
