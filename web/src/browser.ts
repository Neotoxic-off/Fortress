import {
  createFolder,
  downloadUrl,
  fetchNodes,
  moveNodes,
  pickPaths,
  purgeNodes,
  renameNode,
  restoreNodes,
  trashNodes,
} from "./api.js";
import type { BrowserControl, BrowserServices } from "./contracts.js";
import { chooseDestination, confirmDelete, confirmExport } from "./dialogs.js";
import { cloneTemplate, element, isTyping, required } from "./dom.js";
import {
  createListHeader,
  createTile,
  editTileName,
  forgetTiles,
  setSelected,
  tileIdAt,
  tileMeta,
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
  formatCount,
  indexById,
  isFile,
  isPreviewable,
  liveNodes,
  retainSelection,
  searchNodes,
  selectAll,
  selectOnly,
  shortcutName,
  TRASH,
  trashItems,
  type FileNode,
  type FolderNode,
  type Location,
  type NodeId,
  type Selection,
  type VaultNode,
} from "./model.js";
import { preferences, updatePreferences } from "./preferences.js";
import { renderSidebar, ROOT_NAME, TRASH_NAME } from "./sidebar.js";
import { forgetThumbnails } from "./thumbs.js";
import { reportError, showToast } from "./toast.js";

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
}

type ImportMode = "files" | "folders";

const NEW_FOLDER_NAME = "untitled folder";
const MENU_GAP = 6;

const FOLDER_EMPTY: EmptyCopy = {
  title: "This folder is empty",
  detail: "Drop files and folders here, or use Import. Originals are moved into the vault.",
};

const TRASH_EMPTY: EmptyCopy = {
  title: "The Trash is empty",
  detail: "Deleted items wait here until you delete them permanently.",
};

export const TRASH_LABEL = "Move to Trash";

/** Search and folders show only what is outside the Trash; the Trash shows what was moved there. */
export function visibleItems(view: ItemsView): VaultNode[] {
  if (view.query.trim() !== "") return searchNodes(liveNodes(view.nodes), view.query);
  if (view.location === TRASH) return trashItems(view.nodes);
  return childrenOf(liveNodes(view.nodes), view.location);
}

/** Toolbar title and subtitle for what is on screen. */
export function locationHeading(view: HeadingView): Heading {
  const query = view.query.trim();
  if (query !== "") {
    return { name: "Search", detail: `${formatCount(view.items.length, "result")} for “${query}”` };
  }
  const summary = describeItems(view.items);
  if (view.location === TRASH) return { name: TRASH_NAME, detail: summary };
  const chain = ancestry(view.byId, view.location);
  const folder = chain.pop();
  if (folder === undefined) return { name: ROOT_NAME, detail: summary };
  const path = [ROOT_NAME, ...chain.map((parent: FolderNode) => parent.name)].join(" › ");
  return { name: folder.name, detail: `${path} · ${summary}` };
}

export function emptyCopy(query: string, location: Location): EmptyCopy {
  const needle = query.trim();
  if (needle !== "") {
    return { title: "No results", detail: `Nothing in your vault matches “${needle}”.` };
  }
  return location === TRASH ? TRASH_EMPTY : FOLDER_EMPTY;
}

/** "“beach.jpg”" for one item, "3 items" for more. */
function itemsName(nodes: readonly VaultNode[]): string {
  const [only] = nodes;
  return nodes.length === 1 && only !== undefined
    ? `“${only.name}”`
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

export function moveTitle(nodes: readonly VaultNode[]): string {
  const [only] = nodes;
  if (nodes.length === 1 && only !== undefined) return `Move “${only.name}”`;
  return `Move ${formatCount(nodes.length, "Item")}`;
}

export function selectionLabel(count: number): string {
  return `${formatCount(count, "item")} selected`;
}

function attempt(work: Promise<void>): void {
  void work.catch(reportError);
}

function download(file: FileNode): void {
  const link = element("a");
  link.href = downloadUrl(file.id);
  link.download = file.name;
  link.click();
}

function actionButton(item: MenuItem): HTMLButtonElement {
  return itemButton(item, "action-button", item.run);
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
  };
}

export class Browser implements BrowserControl {
  private readonly services: BrowserServices;
  private readonly elements: BrowserElements;
  private readonly tiles: Map<NodeId, HTMLElement> = new Map<NodeId, HTMLElement>();
  private readonly listHeader: HTMLElement = createListHeader();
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
  private selection: Selection = EMPTY_SELECTION;
  private items: readonly VaultNode[] = [];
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
      attempt(this.deleteSelection());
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
    "mod+l": (): void => {
      this.services.onLock();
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
    this.elements.selectionClear.addEventListener("click", () => {
      this.select(EMPTY_SELECTION);
    });
  }

  public async reload(): Promise<void> {
    this.showViewMode(preferences().viewMode);
    this.setNodes(await fetchNodes());
    this.render();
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
    this.render();
  }

  public handleKey(event: KeyboardEvent): void {
    if (isTyping(event.target)) return;
    // Enter on a focused button presses it instead of opening the selection.
    if (event.key === "Enter" && event.target instanceof HTMLButtonElement) return;
    const action = this.shortcuts[shortcutName(event)];
    if (action === undefined) return;
    event.preventDefault();
    action();
  }

  public dropTargetName(): string {
    const target = this.targetFolder();
    return target === null ? ROOT_NAME : (this.byId.get(target)?.name ?? ROOT_NAME);
  }

  public importPaths(paths: readonly string[]): void {
    attempt(this.services.imports.start(this.targetFolder(), paths));
  }

  private wireToolbar(): void {
    const { back, forward, search, newFolder, importButton, lock } = this.elements;
    back.addEventListener("click", () => {
      this.travel(this.backStack, this.forwardStack);
    });
    forward.addEventListener("click", () => {
      this.travel(this.forwardStack, this.backStack);
    });
    search.addEventListener("input", () => {
      this.search(search.value);
    });
    search.addEventListener("keydown", (event: KeyboardEvent) => {
      this.onSearchKey(event);
    });
    newFolder.addEventListener("click", () => {
      attempt(this.newFolder());
    });
    importButton.addEventListener("click", () => {
      const box = importButton.getBoundingClientRect();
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
    const { viewGrid, viewList } = this.elements;
    viewGrid.addEventListener("click", () => {
      this.setViewMode("grid");
    });
    viewList.addEventListener("click", () => {
      this.setViewMode("list");
    });
  }

  private setViewMode(mode: ViewMode): void {
    this.showViewMode(mode);
    attempt(updatePreferences({ viewMode: mode }));
  }

  /** Both views share the same tiles: CSS lays them out as rows under `.is-list`. */
  private showViewMode(mode: ViewMode): void {
    const { grid, viewGrid, viewList } = this.elements;
    grid.classList.toggle("is-list", mode === "list");
    viewGrid.setAttribute("aria-pressed", String(mode === "grid"));
    viewList.setAttribute("aria-pressed", String(mode === "list"));
  }

  private wireGrid(): void {
    const { grid } = this.elements;
    grid.addEventListener("click", (event: MouseEvent) => {
      this.onGridClick(event);
    });
    grid.addEventListener("dblclick", (event: MouseEvent) => {
      this.onGridOpen(event);
    });
    grid.addEventListener("contextmenu", (event: MouseEvent) => {
      this.onContextMenu(event);
    });
  }

  /** Lookups cover only what is outside the Trash, so trashed items never open or rename. */
  private setNodes(nodes: readonly VaultNode[]): void {
    this.nodes = nodes;
    this.live = liveNodes(nodes);
    this.byId = indexById(this.live);
    this.childCount = childCounts(nodes);
  }

  private searching(): boolean {
    return this.query.trim() !== "";
  }

  /** True while the Trash is on screen, not a search. */
  private inTrash(): boolean {
    return this.location === TRASH && !this.searching();
  }

  /** The folder new items go into: the one on screen, or the root elsewhere. */
  private targetFolder(): NodeId | null {
    return this.searching() || this.location === TRASH ? null : this.location;
  }

  private exists(location: Location): boolean {
    return location === null || location === TRASH || this.byId.get(location)?.kind === "folder";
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
    this.items = visibleItems({
      nodes: this.nodes,
      location: this.location,
      query: this.query,
    });
    this.selection = retainSelection(this.selection, this.order());
    this.renderSidebar();
    this.renderToolbar();
    this.renderGrid();
    this.renderActionBar();
  }

  private renderSidebar(): void {
    const view = {
      nodes: this.nodes,
      byId: this.byId,
      location: this.location,
      searching: this.searching(),
    };
    renderSidebar(view, (location: Location) => {
      this.navigate(location);
    });
  }

  private renderToolbar(): void {
    const { back, forward, locationName, locationDetail, emptyTrash } = this.elements;
    const { newFolder, importButton } = this.elements;
    const heading = locationHeading({
      location: this.location,
      query: this.query,
      items: this.items,
      byId: this.byId,
    });
    back.disabled = this.backStack.length === 0;
    forward.disabled = this.forwardStack.length === 0;
    locationName.textContent = heading.name;
    locationDetail.textContent = heading.detail;
    const trash = this.inTrash();
    emptyTrash.hidden = !trash;
    emptyTrash.disabled = this.items.length === 0;
    newFolder.hidden = trash;
    importButton.hidden = trash;
  }

  private renderGrid(): void {
    forgetTiles();
    this.tiles.clear();
    const fragment = document.createDocumentFragment();
    const now = new Date();
    for (const node of this.items) {
      const tile = createTile(node, tileMeta(node, this.childCount.get(node.id) ?? 0), now);
      setSelected(tile, this.selection.ids.has(node.id));
      this.tiles.set(node.id, tile);
      fragment.append(tile);
    }
    this.elements.grid.replaceChildren(this.listHeader, fragment);
    const { emptyState, emptyTitle, emptyDetail } = this.elements;
    const copy = emptyCopy(this.query, this.location);
    emptyState.hidden = this.items.length > 0;
    emptyTitle.textContent = copy.title;
    emptyDetail.textContent = copy.detail;
  }

  private renderActionBar(): void {
    const { actionBar, selectionCount, selectionActions } = this.elements;
    const count = this.selection.ids.size;
    actionBar.hidden = count === 0;
    selectionCount.textContent = count === 0 ? "" : selectionLabel(count);
    selectionActions.replaceChildren(...(count === 0 ? [] : this.itemMenu().map(actionButton)));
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
    const tile = this.tiles.get(id);
    if (tile !== undefined) setSelected(tile, selected);
  }

  /** Updates location and search without rendering; true when anything changed. */
  private moveTo(location: Location): boolean {
    const moved = location !== this.location;
    const searched = this.query !== "";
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

  private travel(from: Location[], to: Location[]): void {
    const next = from.pop();
    if (next === undefined) return;
    to.push(this.location);
    this.location = next;
    this.setQuery("");
    this.selection = EMPTY_SELECTION;
    this.elements.grid.scrollTop = 0;
    this.render();
  }

  private setQuery(query: string): void {
    this.query = query;
    if (this.elements.search.value !== query) this.elements.search.value = query;
  }

  private search(query: string): void {
    this.query = query;
    this.selection = EMPTY_SELECTION;
    this.render();
  }

  private onSearchKey(event: KeyboardEvent): void {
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
    const id = tileIdAt(event.target);
    if (id === null) {
      this.select(EMPTY_SELECTION);
      return;
    }
    const modifiers = { toggle: event.ctrlKey || event.metaKey, range: event.shiftKey };
    this.select(clickSelection(this.selection, this.order(), id, modifiers));
  }

  private onGridOpen(event: MouseEvent): void {
    if (isTyping(event.target)) return;
    const id = tileIdAt(event.target);
    const node = id === null ? undefined : this.byId.get(id);
    if (node !== undefined) this.open(node);
  }

  private onContextMenu(event: MouseEvent): void {
    if (isTyping(event.target)) return;
    event.preventDefault();
    const id = tileIdAt(event.target);
    if (id === null) {
      openMenu(this.backgroundMenu(), event.clientX, event.clientY);
      return;
    }
    if (!this.selection.ids.has(id)) this.select(selectOnly(id));
    openMenu(this.itemMenu(), event.clientX, event.clientY);
  }

  private itemMenu(): MenuItem[] {
    if (this.inTrash()) return this.trashMenu();
    const selected = this.selectedNodes();
    const [only] = selected;
    return [
      {
        label: "Open",
        icon: "open",
        run: (): void => {
          this.openSelection();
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
        icon: "download",
        hint: "Write unencrypted copies to a folder you choose",
        run: (): void => {
          attempt(this.exportSelection());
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
    ];
  }

  private pickAndImport(mode: ImportMode): void {
    const target = this.targetFolder();
    attempt(
      pickPaths(mode).then(async (paths: readonly string[]) => {
        if (paths.length > 0) await this.services.imports.start(target, paths);
      }),
    );
  }

  private openSelection(): void {
    if (this.inTrash()) return;
    const [first] = this.selectedNodes();
    if (first !== undefined) this.open(first);
  }

  private open(node: VaultNode): void {
    if (node.kind === "folder") {
      this.navigate(node.id);
      return;
    }
    const kind = fileKind(node.mime);
    if (!isPreviewable(kind)) {
      download(node);
      return;
    }
    const siblings = this.items
      .filter(isFile)
      .filter((file: FileNode) => fileKind(file.mime) === kind);
    this.services.viewer.open(siblings, node.id);
  }

  private renameSelection(): void {
    const selected = this.selectedNodes();
    const [only] = selected;
    if (selected.length === 1 && only !== undefined) this.rename(only.id);
  }

  private rename(id: NodeId): void {
    const tile = this.tiles.get(id);
    const node = this.byId.get(id);
    if (tile === undefined || node === undefined) return;
    tile.scrollIntoView({ block: "nearest" });
    attempt(this.renameFrom(tile, node));
  }

  private async renameFrom(tile: HTMLElement, node: VaultNode): Promise<void> {
    const name = await editTileName(tile, node.name, isFile(node));
    if (name === null) return;
    try {
      await renameNode(node.id, name);
    } finally {
      await this.reload();
    }
  }

  private async newFolder(): Promise<void> {
    const parent = this.targetFolder();
    const folder = await createFolder(parent, NEW_FOLDER_NAME);
    this.moveTo(parent);
    this.selection = selectOnly(folder.id);
    await this.reload();
    this.rename(folder.id);
  }

  private async createFolderIn(parent: NodeId | null, name: string): Promise<NodeId> {
    const folder = await createFolder(parent, name);
    await this.reload();
    return folder.id;
  }

  private async moveSelection(): Promise<void> {
    const selected = this.selectedNodes();
    if (selected.length === 0) return;
    const moving = new Set(selected.map((node: VaultNode) => node.id));
    const destination = await chooseDestination({
      title: moveTitle(selected),
      nodes: (): readonly VaultNode[] => this.live,
      moving,
      createFolder: (parent: NodeId | null, name: string): Promise<NodeId> =>
        this.createFolderIn(parent, name),
    });
    if (destination === null) return;
    await moveNodes([...moving], destination.parent);
    this.select(EMPTY_SELECTION);
    await this.reload();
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
    const ids = this.selectedIds();
    if (ids.length === 0) return;
    await trashNodes(ids);
    await this.afterChange();
    showToast(movedToTrashMessage(ids.length));
  }

  private async restoreSelection(): Promise<void> {
    const ids = this.selectedIds();
    if (ids.length === 0) return;
    await restoreNodes(ids);
    await this.afterChange();
    showToast(putBackMessage(ids.length));
  }

  private async purgeSelection(): Promise<void> {
    const selected = this.selectedNodes();
    if (selected.length === 0) return;
    if (!(await confirmDelete(deleteQuestion(selected)))) return;
    await purgeNodes(selected.map((node: VaultNode) => node.id));
    await this.afterChange();
  }

  private async emptyTrash(): Promise<void> {
    const trashed = trashItems(this.nodes);
    if (trashed.length === 0) return;
    if (!(await confirmDelete(emptyTrashQuestion(trashed.length)))) return;
    await purgeNodes(trashed.map((node: VaultNode) => node.id));
    await this.afterChange();
  }

  /** Warns, lets the user pick a folder in a native dialog, then exports into it. */
  private async exportSelection(): Promise<void> {
    const selected = this.selectedNodes();
    if (selected.length === 0) return;
    if (!(await confirmExport(exportQuestion(selected)))) return;
    const [destination] = await pickPaths("export");
    if (destination === undefined) return;
    await this.services.exports.start(
      selected.map((node: VaultNode) => node.id),
      destination,
    );
  }
}
