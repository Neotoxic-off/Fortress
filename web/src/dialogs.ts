import { ApiError, OLDER_COPY_CODE, unlockVault } from "./api.js";
import { button, icon, nameElement, required } from "./dom.js";
import { folderRows, withDescendants, type NodeId, type TreeRow, type VaultNode } from "./model.js";
import { errorMessage } from "./toast.js";

export interface MoveRequest {
  readonly title: string;
  /** The vault contents, read again after a folder is created. */
  readonly nodes: () => readonly VaultNode[];
  /** The name of the top, above every folder. */
  readonly root: string;
  readonly moving: ReadonlySet<NodeId>;
  /** Creates a folder, refreshes the vault contents and returns the new id. */
  readonly createFolder: (parent: NodeId | null, name: string) => Promise<NodeId>;
}

export interface Destination {
  readonly parent: NodeId | null;
}

interface MoveElements {
  readonly dialog: HTMLDialogElement;
  readonly title: HTMLElement;
  readonly tree: HTMLElement;
  readonly nameRow: HTMLElement;
  readonly name: HTMLInputElement;
  readonly create: HTMLButtonElement;
  readonly error: HTMLElement;
  readonly newFolder: HTMLButtonElement;
  readonly cancel: HTMLButtonElement;
  readonly confirm: HTMLButtonElement;
}

const CONFIRM: string = "confirm";
/** The return value of a question closed by the app, not by the user. */
const DISMISSED: string = "dismissed";
const CANCEL: string = "cancel";
/** Alert dialogs in index.html, each with `<name>-dialog`, `-title`, `-cancel` and `-confirm`. */
const ALERTS: readonly [
  "delete",
  "export-warning",
  "duplicates",
  "handoff",
  "show-only",
  "first-import",
  "older-copy",
  "remove-device",
  "erase-export",
  "remove-person",
  "leave-folder",
] = [
  "delete",
  "export-warning",
  "duplicates",
  "handoff",
  "show-only",
  "first-import",
  "older-copy",
  "remove-device",
  "erase-export",
  "remove-person",
  "leave-folder",
];

type AlertName = (typeof ALERTS)[number];
const TREE_STEPS: Readonly<Record<string, number>> = { ArrowDown: 1, ArrowUp: -1 };

let installed: boolean = false;

/** True when moving into `target` would change nothing. */
export function alreadyInside(
  nodes: readonly VaultNode[],
  moving: ReadonlySet<NodeId>,
  target: NodeId | null,
): boolean {
  return nodes
    .filter((node: VaultNode) => moving.has(node.id))
    .every((node: VaultNode) => node.parent === target);
}

export function installDialogs(): void {
  if (installed) return;
  installed = true;
  for (const name of ALERTS) {
    const dialog: HTMLDialogElement = required(`${name}-dialog`, HTMLDialogElement);
    required(`${name}-cancel`, HTMLButtonElement).addEventListener("click", () => {
      dialog.close(CANCEL);
    });
    required(`${name}-confirm`, HTMLButtonElement).addEventListener("click", () => {
      dialog.close(CONFIRM);
    });
  }
}

/** Asks before deleting for good; resolves true only when the user confirms. */
export function confirmDelete(title: string): Promise<boolean> {
  return ask("delete", title);
}

/** Says what removing a PC does and does not; resolves true to go on. */
export function confirmRemoveDevice(title: string): Promise<boolean> {
  return ask("remove-device", title);
}

/** Says what removing someone from a shared folder does and does not; true to go on. */
export function confirmRemovePerson(title: string): Promise<boolean> {
  return ask("remove-person", title);
}

/** Says what leaving a shared folder does; resolves true to go on. */
export function confirmLeaveFolder(title: string): Promise<boolean> {
  return ask("leave-folder", title);
}

/** Says what Show Only These guards and what it does not; resolves true to go on. */
export function confirmShowOnly(title: string): Promise<boolean> {
  return ask("show-only", title);
}

/** Says, before the first import, that originals are erased; resolves true to go on. */
export function confirmFirstImport(): Promise<boolean> {
  return ask("first-import", "Before your first import");
}

/**
 * Says the vault is older than this PC last saw, with the server's `detail` naming the files;
 * resolves true when the user opens it anyway.
 */
export function confirmOlderCopy(
  detail: string,
  title: string = "This vault is older than expected",
): Promise<boolean> {
  required("older-copy-detail", HTMLElement).textContent = detail;
  return ask("older-copy", title);
}

/**
 * Unlocks with `password`. A vault older than this PC last saw, as after putting back a backup,
 * opens only once the user says so; otherwise its refusal is thrown.
 */
export async function unlockKnowingly(password: string): Promise<void> {
  try {
    await unlockVault(password);
  } catch (error: unknown) {
    if (!(error instanceof ApiError) || error.code !== OLDER_COPY_CODE) throw error;
    if (!(await confirmOlderCopy(error.message))) throw error;
    await unlockVault(password, true);
  }
}

/** Warns that an export writes unencrypted copies; resolves true when the user goes on. */
export function confirmExport(title: string): Promise<boolean> {
  required("export-clean", HTMLInputElement).checked = true;
  return ask("export-warning", title);
}

/**
 * Asks whether to import files the vault already holds: true for Import Anyway, false for Skip,
 * null when `dismissImportDuplicates` closed it without an answer.
 */
export function confirmImportDuplicates(title: string): Promise<boolean | null> {
  return askUnlessDismissed("duplicates", title);
}

/** Closes the duplicates question, if open, without answering it. */
export function dismissImportDuplicates(): void {
  dismiss("duplicates");
}

/** Closes everything asked over the vault, unanswered: it is locking. */
export function dismissQuestions(): void {
  for (const name of [...ALERTS, "move", "tags", "login", "rename-device"]) {
    const dialog: HTMLDialogElement = required(`${name}-dialog`, HTMLDialogElement);
    if (dialog.open) dialog.close(DISMISSED);
  }
}

/** Closes the question about items from Explorer, if open, without answering it. */
export function dismissHandoff(): void {
  dismiss("handoff");
}

/** The user's answer, or null when the app closed the question without one. */
export async function askUnlessDismissed(name: AlertName, title: string): Promise<boolean | null> {
  const confirmed: boolean = await ask(name, title);
  return required(`${name}-dialog`, HTMLDialogElement).returnValue === DISMISSED ? null : confirmed;
}

function dismiss(name: AlertName): void {
  const dialog: HTMLDialogElement = required(`${name}-dialog`, HTMLDialogElement);
  if (dialog.open) dialog.close(DISMISSED);
}

/** Whether the export just confirmed removes location and camera details from photos. */
export function exportCleansPhotos(): boolean {
  return required("export-clean", HTMLInputElement).checked;
}

function ask(name: AlertName, title: string): Promise<boolean> {
  const dialog: HTMLDialogElement = required(`${name}-dialog`, HTMLDialogElement);
  required(`${name}-title`, HTMLElement).textContent = title;
  dialog.returnValue = "";
  dialog.showModal();
  required(`${name}-cancel`, HTMLButtonElement).focus();
  return new Promise((resolve: (confirmed: boolean) => void) => {
    dialog.addEventListener(
      "close",
      () => {
        resolve(dialog.returnValue === CONFIRM);
      },
      { once: true },
    );
  });
}

/** Lets the user pick a folder to move items into; null when cancelled. */
export function chooseDestination(request: MoveRequest): Promise<Destination | null> {
  return new Promise((resolve: (destination: Destination | null) => void) => {
    const session: MoveSession = new MoveSession(request, resolve);
    session.open();
  });
}

function moveElements(): MoveElements {
  return {
    dialog: required("move-dialog", HTMLDialogElement),
    title: required("move-title", HTMLElement),
    tree: required("move-tree", HTMLElement),
    nameRow: required("move-name-row", HTMLElement),
    name: required("move-name", HTMLInputElement),
    create: required("move-create", HTMLButtonElement),
    error: required("move-error", HTMLElement),
    newFolder: required("move-new-folder", HTMLButtonElement),
    cancel: required("move-cancel", HTMLButtonElement),
    confirm: required("move-confirm", HTMLButtonElement),
  };
}

/** One showing of the move dialog; its listeners all go away when it closes. */
class MoveSession {
  private readonly request: MoveRequest;
  private readonly resolve: (destination: Destination | null) => void;
  private readonly elements: MoveElements = moveElements();
  private readonly listening: AbortController = new AbortController();
  private readonly rows: Map<HTMLButtonElement, NodeId | null> = new Map<
    HTMLButtonElement,
    NodeId | null
  >();
  private target: NodeId | null = null;
  private result: Destination | null = null;

  public constructor(request: MoveRequest, resolve: (destination: Destination | null) => void) {
    this.request = request;
    this.resolve = resolve;
  }

  public open(): void {
    const { dialog, title, nameRow, name, create, error }: MoveElements = this.elements;
    title.textContent = this.request.title;
    nameRow.hidden = true;
    name.value = "";
    create.disabled = false;
    error.hidden = true;
    this.wire();
    this.render();
    dialog.showModal();
    this.focusTarget();
  }

  private wire(): void {
    const { dialog, tree, newFolder, create, name, cancel, confirm }: MoveElements = this.elements;
    const options: AddEventListenerOptions = { signal: this.listening.signal };
    dialog.addEventListener(
      "close",
      () => {
        this.finish();
      },
      options,
    );
    tree.addEventListener(
      "keydown",
      (event: KeyboardEvent) => {
        this.onTreeKey(event);
      },
      options,
    );
    newFolder.addEventListener(
      "click",
      () => {
        this.showNameRow();
      },
      options,
    );
    create.addEventListener(
      "click",
      () => {
        this.create();
      },
      options,
    );
    name.addEventListener(
      "keydown",
      (event: KeyboardEvent) => {
        this.onNameKey(event);
      },
      options,
    );
    cancel.addEventListener(
      "click",
      () => {
        dialog.close(CANCEL);
      },
      options,
    );
    confirm.addEventListener(
      "click",
      () => {
        this.confirm();
      },
      options,
    );
  }

  private render(): void {
    const nodes: readonly VaultNode[] = this.request.nodes();
    const rows: TreeRow[] = folderRows(nodes, "all", withDescendants(nodes, this.request.moving));
    this.rows.clear();
    this.elements.tree.replaceChildren(
      this.treeRow(null, this.request.root, 0),
      ...rows.map((row: TreeRow) => this.treeRow(row.folder.id, row.folder.name, row.depth + 1)),
    );
    this.elements.confirm.disabled = alreadyInside(nodes, this.request.moving, this.target);
  }

  private treeRow(id: NodeId | null, name: string, depth: number): HTMLButtonElement {
    const row: HTMLButtonElement = button("tree-row", "", () => {
      this.choose(id);
    });
    row.setAttribute("role", "option");
    row.style.setProperty("--depth", String(depth));
    row.append(icon(id === null ? "all" : "folder"), nameElement("span", "", name));
    row.addEventListener("dblclick", () => {
      this.confirm();
    });
    this.rows.set(row, id);
    this.paint(row);
    return row;
  }

  private choose(id: NodeId | null): void {
    this.target = id;
    for (const row of this.rows.keys()) this.paint(row);
    this.elements.confirm.disabled = alreadyInside(this.request.nodes(), this.request.moving, id);
  }

  private paint(row: HTMLButtonElement): void {
    const selected: boolean = this.rows.get(row) === this.target;
    row.classList.toggle("is-selected", selected);
    row.setAttribute("aria-selected", String(selected));
    row.tabIndex = selected ? 0 : -1;
  }

  private targetRow(): HTMLButtonElement | undefined {
    return [...this.rows.keys()].find(
      (row: HTMLButtonElement) => this.rows.get(row) === this.target,
    );
  }

  private focusTarget(): void {
    const row: HTMLButtonElement | undefined = this.targetRow();
    row?.focus();
    row?.scrollIntoView({ block: "nearest" });
  }

  private onTreeKey(event: KeyboardEvent): void {
    if (event.key === "Enter") {
      event.preventDefault();
      this.confirm();
      return;
    }
    const step: number | undefined = TREE_STEPS[event.key];
    if (step === undefined) return;
    event.preventDefault();
    const rows: HTMLButtonElement[] = [...this.rows.keys()];
    const current: number = rows.findIndex(
      (row: HTMLButtonElement) => this.rows.get(row) === this.target,
    );
    const next: HTMLButtonElement | undefined =
      rows[Math.min(rows.length - 1, Math.max(0, current + step))];
    if (next === undefined) return;
    this.choose(this.rows.get(next) ?? null);
    this.focusTarget();
  }

  private showNameRow(): void {
    this.elements.nameRow.hidden = false;
    this.elements.error.hidden = true;
    this.elements.name.focus();
  }

  private onNameKey(event: KeyboardEvent): void {
    if (event.key !== "Enter") return;
    event.preventDefault();
    this.create();
  }

  private create(): void {
    const { name, create }: MoveElements = this.elements;
    const folderName: string = name.value.trim();
    if (folderName === "") {
      this.showError("Enter a name for the new folder.");
      return;
    }
    create.disabled = true;
    void this.request
      .createFolder(this.target, folderName)
      .then((id: NodeId) => {
        this.showCreated(id);
      })
      .catch((error: unknown) => {
        this.showError(errorMessage(error));
      })
      .finally(() => {
        create.disabled = false;
      });
  }

  private showCreated(id: NodeId): void {
    if (this.listening.signal.aborted) return;
    this.target = id;
    this.elements.nameRow.hidden = true;
    this.elements.name.value = "";
    this.elements.error.hidden = true;
    this.render();
    this.focusTarget();
  }

  private showError(message: string): void {
    if (this.listening.signal.aborted) return;
    this.elements.error.textContent = message;
    this.elements.error.hidden = false;
  }

  private confirm(): void {
    if (this.elements.confirm.disabled) return;
    this.result = { parent: this.target };
    this.elements.dialog.close(CONFIRM);
  }

  private finish(): void {
    this.listening.abort();
    this.resolve(this.result);
  }
}
