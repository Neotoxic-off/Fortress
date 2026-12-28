import { element, icon, nameElement, required, type IconName } from "./dom.js";
import { FALLBACK_GLYPHS, type ViewMode } from "./grid.js";
import { closeMenu, nextIndex } from "./menu.js";
import {
  ancestry,
  compareNames,
  fileKind,
  type FolderNode,
  indexById,
  type NodeId,
  type VaultNode,
  visibleText,
} from "./model.js";
import { showPane } from "./panes.js";
import { chooseTheme } from "./settings.js";
import { THEME_LABELS, THEMES, themeSwatch, type ThemeName } from "./theme.js";

/** Opens the palette while the browser is on screen and no dialog is open. */
/** Ctrl+Space (Alt+Space opens the window menu of Windows); the key of the space bar is " ". */
export const PALETTE_SHORTCUT: string = "mod+ ";
/** The most folders and files listed, so a short query on a large vault renders at once. */
export const MATCH_LIMIT: number = 50;
export const PATH_SEPARATOR: string = " › ";

const WORD_START_BONUS: number = 4;
const CONSECUTIVE_BONUS: number = 2;
const ARROW_STEPS: Readonly<Record<string, number>> = { ArrowDown: 1, ArrowUp: -1 };

/** Browser actions the palette runs through the browser's own handlers. */
export type BrowserCommand =
  | "files"
  | "new-folder"
  | "import-files"
  | "import-folders"
  | "export"
  | "view-grid"
  | "view-list"
  | "photos"
  | "new-shared"
  | "join-shared";

export type PaletteCommand =
  | { readonly kind: "browser"; readonly name: BrowserCommand }
  /** Clicks a button of the page (Settings, Back Up, Check, Lock), which keeps its handler. */
  | { readonly kind: "button"; readonly id: string }
  | { readonly kind: "theme"; readonly theme: ThemeName };

export interface PaletteAction {
  readonly label: string;
  readonly icon: IconName;
  readonly command: PaletteCommand;
}

/** What the palette searches and which of its actions apply, read when it opens. */
export interface PaletteView {
  /** Everything outside the Trash. */
  readonly nodes: readonly VaultNode[];
  /** Items outside the Trash are selected. */
  readonly canExport: boolean;
  readonly viewMode: ViewMode;
  /** The vault holds a photo or a video outside the Trash, so Photos has something to show. */
  readonly hasPhotos: boolean;
  /** False in a shared folder the user may only view. */
  readonly canEdit: boolean;
  /** The name of the top, above every folder. */
  readonly root: string;
}

export interface NodeMatch {
  readonly node: VaultNode;
  /** The folders above it: "Travel › Iceland 2026". */
  readonly path: string;
}

export interface PaletteResults {
  readonly actions: readonly PaletteAction[];
  readonly nodes: readonly NodeMatch[];
}

/** What the palette needs from the browser (browser.ts). */
export interface PaletteHost {
  paletteView(): PaletteView;
  runCommand(command: BrowserCommand): void;
  /** Opens a folder, or a file in the viewer from its folder. */
  reveal(id: NodeId): void;
}

const NO_VIEW: PaletteView = {
  nodes: [],
  canExport: false,
  viewMode: "grid",
  hasPhotos: false,
  canEdit: false,
  root: "",
};

interface Scored<T> {
  readonly item: T;
  readonly name: string;
  readonly score: number;
}

interface Entry {
  readonly option: HTMLElement;
  readonly choose: () => void;
}

/**
 * Folded names and id maps, computed once per palette snapshot instead of on every keystroke.
 * Weak keys let them go with the snapshot, so no name outlives a lock.
 */
const foldedNames: WeakMap<object, string> = new WeakMap<object, string>();
const snapshotIndexes: WeakMap<readonly VaultNode[], Map<NodeId, VaultNode>> = new WeakMap<
  readonly VaultNode[],
  Map<NodeId, VaultNode>
>();

/** Lowercase and without accents: "Été" becomes "ete". */
export function foldText(text: string): string {
  return text.toLocaleLowerCase().normalize("NFD").replace(/\p{M}/gu, "");
}

/** The query as names are matched against it: folded, spaces left out. */
export function searchKey(query: string): string {
  return foldText(query).replace(/\s/gu, "");
}

/**
 * How well `key` matches `name` (both folded) as a subsequence; null when it does not. Each
 * matched letter scores, more at the start of a word or right after the previous one. Every
 * place the first letter appears is tried, so "ice" finds the word in "picture iceland".
 */
export function matchScore(key: string, name: string): number | null {
  if (key === "") return null;
  const first: string = key.charAt(0);
  let best: number | null = null;
  for (
    let start: number = name.indexOf(first);
    start >= 0;
    start = name.indexOf(first, start + 1)
  ) {
    const score: number | null = scoreFrom(key, name, start);
    if (score !== null && (best === null || score > best)) best = score;
  }
  return best;
}

function scoreFrom(key: string, name: string, start: number): number | null {
  let score: number = 0;
  let from: number = start;
  for (const letter of key) {
    const index: number = name.indexOf(letter, from);
    if (index < 0) return null;
    const consecutive: number = index === from && index > start ? CONSECUTIVE_BONUS : 0;
    score += 1 + consecutive + (startsWord(name, index) ? WORD_START_BONUS : 0);
    from = index + letter.length;
  }
  return score;
}

function startsWord(name: string, index: number): boolean {
  const before: string = name.charAt(index - 1);
  return index === 0 || !/[\p{L}\p{N}]/u.test(before);
}

/** The items whose name matches `query`, best first, ties by name; none for an empty query. */
export function rankMatches<T extends object>(
  query: string,
  items: readonly T[],
  nameOf: (item: T) => string,
): T[] {
  const key: string = searchKey(query);
  if (key === "") return [];
  return items
    .flatMap((item: T): Scored<T>[] => {
      const name: string = nameOf(item);
      const score: number | null = matchScore(key, foldedName(item, name));
      return score === null ? [] : [{ item, name, score }];
    })
    .sort((left: Scored<T>, right: Scored<T>) => {
      return right.score - left.score || compareNames(left.name, right.name);
    })
    .map((scored: Scored<T>) => scored.item);
}

function foldedName(item: object, name: string): string {
  const cached: string | undefined = foldedNames.get(item);
  if (cached !== undefined) return cached;
  const folded: string = foldText(name);
  foldedNames.set(item, folded);
  return folded;
}

function snapshotIndex(nodes: readonly VaultNode[]): Map<NodeId, VaultNode> {
  const cached: Map<NodeId, VaultNode> | undefined = snapshotIndexes.get(nodes);
  if (cached !== undefined) return cached;
  const created: Map<NodeId, VaultNode> = indexById(nodes);
  snapshotIndexes.set(nodes, created);
  return created;
}

/** Every action that applies now, in the order an empty query lists them. */
export function paletteActions(view: Omit<PaletteView, "nodes" | "root">): PaletteAction[] {
  const other: ViewMode = view.viewMode === "grid" ? "list" : "grid";
  const exportAction: PaletteAction = browserAction("Export Selection…", "export", "export");
  return [
    ...(view.hasPhotos ? [browserAction("Photos", "photos", "photos")] : []),
    ...(view.canEdit ? editActions() : []),
    ...(view.canExport ? [exportAction] : []),
    browserAction("New Shared Folder…", "people", "new-shared"),
    browserAction("Join a Shared Folder…", "people", "join-shared"),
    buttonAction("Back Up Vault…", "download", "backup-reminder-button"),
    buttonAction("Check Vault…", "check", "check-vault-button"),
    buttonAction("Passwords", "key", "passwords-button"),
    buttonAction("Devices", "laptop", "devices-button"),
    buttonAction("Settings", "settings", "settings-button"),
    other === "list"
      ? browserAction("Switch to List", "documents", "view-list")
      : browserAction("Switch to Grid", "all", "view-grid"),
    buttonAction("Lock Vault", "lock", "lock-button"),
    ...THEMES.map(themeAction),
  ];
}

function editActions(): PaletteAction[] {
  return [
    browserAction("New Folder", "folder-plus", "new-folder"),
    browserAction("Import Files…", "plus", "import-files"),
    browserAction("Import Folders…", "folder", "import-folders"),
  ];
}

function browserAction(label: string, glyph: IconName, name: BrowserCommand): PaletteAction {
  return { label, icon: glyph, command: { kind: "browser", name } };
}

function buttonAction(label: string, glyph: IconName, id: string): PaletteAction {
  return { label, icon: glyph, command: { kind: "button", id } };
}

function themeAction(theme: ThemeName): PaletteAction {
  return {
    label: `Theme: ${THEME_LABELS[theme]}`,
    icon: "settings",
    command: { kind: "theme", theme },
  };
}

/** The actions and the folders and files matching `query`; an empty query lists only actions. */
export function paletteResults(query: string, view: PaletteView): PaletteResults {
  const actions: PaletteAction[] = paletteActions(view);
  if (searchKey(query) === "") return { actions, nodes: [] };
  const byId: Map<NodeId, VaultNode> = snapshotIndex(view.nodes);
  const nodes: VaultNode[] = rankMatches(query, view.nodes, (node: VaultNode) => node.name);
  return {
    actions: rankMatches(query, actions, (action: PaletteAction) => action.label),
    nodes: nodes.slice(0, MATCH_LIMIT).map((node: VaultNode) => ({
      node,
      path: nodePath(byId, node, view.root),
    })),
  };
}

/** The folders above `node`, or `root` for what is at the top. */
export function nodePath(
  byId: ReadonlyMap<NodeId, VaultNode>,
  node: VaultNode,
  root: string,
): string {
  const folders: FolderNode[] = ancestry(byId, node.parent);
  if (folders.length === 0) return root;
  return folders.map((folder: VaultNode) => visibleText(folder.name)).join(PATH_SEPARATOR);
}

function nodeGlyph(node: VaultNode): IconName {
  return node.kind === "folder" ? "folder" : FALLBACK_GLYPHS[fileKind(node)];
}

function optionElement(art: Element, name: string, path: string): HTMLElement {
  const option: HTMLDivElement = element("div", "palette-option");
  option.setAttribute("role", "option");
  option.setAttribute("aria-selected", "false");
  const text: HTMLSpanElement = element("span", "palette-text");
  text.append(nameElement("span", "palette-name", name));
  if (path !== "") text.append(element("span", "palette-path", path));
  option.append(art, text);
  return option;
}

function actionArt(action: PaletteAction): Element {
  const { command }: PaletteAction = action;
  if (command.kind !== "theme") return icon(action.icon);
  return themeSwatch(command.theme);
}

/** A labelled group of options, or nothing when it has none. */
function group(label: string, entries: readonly Entry[]): HTMLElement[] {
  if (entries.length === 0) return [];
  const created: HTMLDivElement = element("div", "palette-group");
  created.setAttribute("role", "group");
  created.setAttribute("aria-label", label);
  const heading: HTMLDivElement = element("div", "palette-heading", label);
  heading.setAttribute("aria-hidden", "true");
  created.append(heading, ...entries.map((entry: Entry) => entry.option));
  return [created];
}

/** Ctrl+Space: a search field over the actions and every folder and file of the vault. */
export class CommandPalette {
  private readonly host: PaletteHost;
  private readonly dialog: HTMLDialogElement = required("palette-dialog", HTMLDialogElement);
  private readonly input: HTMLInputElement = required("palette-input", HTMLInputElement);
  private readonly results: HTMLElement = required("palette-results", HTMLElement);
  private readonly empty: HTMLElement = required("palette-empty", HTMLElement);
  private view: PaletteView = NO_VIEW;
  private entries: readonly Entry[] = [];
  private active: number = -1;

  public constructor(host: PaletteHost) {
    this.host = host;
    this.input.addEventListener("input", () => {
      this.render();
    });
    this.input.addEventListener("keydown", (event: KeyboardEvent) => {
      this.onKey(event);
    });
    // A click on the backdrop lands on the dialog itself.
    this.dialog.addEventListener("click", (event: MouseEvent) => {
      if (event.target === this.dialog) this.dialog.close();
    });
    this.dialog.addEventListener("close", () => {
      this.forget();
    });
  }

  public open(): void {
    closeMenu();
    this.view = this.host.paletteView();
    this.input.value = "";
    this.render();
    this.dialog.showModal();
    this.input.focus();
  }

  /** Names stay out of the page once the palette closes. */
  private forget(): void {
    this.view = NO_VIEW;
    this.entries = [];
    this.results.replaceChildren();
    this.input.value = "";
    this.input.removeAttribute("aria-activedescendant");
  }

  private render(): void {
    const found: PaletteResults = paletteResults(this.input.value, this.view);
    const actions: Entry[] = found.actions.map((action: PaletteAction) =>
      this.entry(optionElement(actionArt(action), action.label, ""), () => {
        this.runAction(action.command);
      }),
    );
    const nodes: Entry[] = found.nodes.map((match: NodeMatch) =>
      this.entry(optionElement(icon(nodeGlyph(match.node)), match.node.name, match.path), () => {
        showPane("browser");
        this.host.reveal(match.node.id);
      }),
    );
    this.entries = [...actions, ...nodes];
    this.entries.forEach((entry: Entry, index: number) => {
      entry.option.id = `palette-option-${String(index)}`;
    });
    this.results.replaceChildren(...group("Actions", actions), ...group("Folders & Files", nodes));
    this.empty.hidden = this.entries.length > 0;
    this.setActive(this.entries.length > 0 ? 0 : -1);
  }

  private entry(option: HTMLElement, choose: () => void): Entry {
    const created: Entry = { option, choose };
    option.addEventListener("click", () => {
      this.choose(created);
    });
    return created;
  }

  private runAction(command: PaletteCommand): void {
    if (command.kind === "browser") {
      showPane("browser");
      this.host.runCommand(command.name);
    } else if (command.kind === "theme") {
      chooseTheme(command.theme);
    } else {
      required(command.id, HTMLButtonElement).click();
    }
  }

  private onKey(event: KeyboardEvent): void {
    const step: number | undefined = ARROW_STEPS[event.key];
    if (step !== undefined) {
      event.preventDefault();
      this.setActive(nextIndex(this.active, step, this.entries.length));
      return;
    }
    if (event.key !== "Enter") return;
    // The browser must not act on this Enter too once the palette has closed.
    event.preventDefault();
    event.stopPropagation();
    const entry: Entry | undefined = this.entries[this.active];
    if (entry !== undefined) this.choose(entry);
  }

  private setActive(index: number): void {
    this.entries[this.active]?.option.setAttribute("aria-selected", "false");
    this.active = index;
    const option: HTMLElement | undefined = this.entries[index]?.option;
    if (option === undefined) {
      this.input.removeAttribute("aria-activedescendant");
      return;
    }
    option.setAttribute("aria-selected", "true");
    option.scrollIntoView({ block: "nearest" });
    this.input.setAttribute("aria-activedescendant", option.id);
  }

  /** Closes first, so focus is back where it was before the action moves it. */
  private choose(entry: Entry): void {
    this.dialog.close();
    entry.choose();
  }
}
