import { fetchExplorerMenu, saveExplorerMenu } from "./api.js";
import { askUnlessDismissed } from "./dialogs.js";
import { element, icon, required } from "./dom.js";
import { baseName } from "./imports.js";
import { formatCount } from "./model.js";
import type { HandoffItem, HandoffOffer, ImportFailure } from "./schema.js";
import { reportError, showToast } from "./toast.js";

const MENU_IS_OFF: string = "Add to Fortress is turned off in Settings, so nothing was added.";
const FOLDER_NOTE: string = "Folder, with everything inside";
/** Control characters, and those that reorder the text around them. */
const DECEPTIVE: RegExp = /[\p{Cc}\u061C\u200E\u200F\u202A-\u202E\u2066-\u2069]/gu;
const FIRST_STRONG_ISOLATE: string = "\u2068";
const POP_ISOLATE: string = "\u2069";
const HEX: number = 16;
const CODE_DIGITS: number = 4;

/** The parts of a checkbox the menu setting uses. */
export interface Toggle {
  checked: boolean;
  disabled: boolean;
}

/** What asking about items sent from Explorer needs; the server holds the waiting batches. */
export interface HandoffSources {
  readonly fetchNext: () => Promise<HandoffOffer | null>;
  /** True to add the items, false to decline, null when the vault locked before an answer. */
  readonly ask: (offer: HandoffOffer) => Promise<boolean | null>;
  readonly accept: (offer: HandoffOffer) => Promise<void>;
  readonly decline: (id: string) => Promise<void>;
  /** Tells that none of the items can be added. */
  readonly refuse: (message: string) => void;
}

/** What the question shows about one item. */
export interface HandoffRow {
  readonly name: string;
  readonly path: string;
  /** Empty for a file. */
  readonly note: string;
  /** Empty when the item is where Explorer said. */
  readonly sentAs: string;
}

/** Writes characters that could disguise a name as their code: "[U+202E]". */
export function visibleText(text: string): string {
  return text.replace(DECEPTIVE, (character: string) => {
    const code: string = (character.codePointAt(0) ?? 0).toString(HEX).toUpperCase();
    return `[U+${code.padStart(CODE_DIGITS, "0")}]`;
  });
}

/** A name for the middle of a sentence, which its writing direction cannot reorder. */
function quoted(path: string): string {
  return `“${FIRST_STRONG_ISOLATE}${visibleText(baseName(path))}${POP_ISOLATE}”`;
}

function folderCount(offer: HandoffOffer): number {
  return offer.items.filter((item: HandoffItem) => item.folder).length;
}

export function handoffQuestion(offer: HandoffOffer): string {
  const count: number = offer.items.length;
  return `Add ${formatCount(count, folderCount(offer) === count ? "folder" : "item")} to Unsorted?`;
}

/** Says which items stay out and why; empty when all can be added. */
export function leftOutMessage(refused: readonly ImportFailure[]): string {
  const [first]: readonly ImportFailure[] = refused;
  if (first === undefined) return "";
  const name: string = quoted(first.path);
  return refused.length === 1
    ? `${name} can’t be added. ${first.reason}`
    : `${formatCount(refused.length, "item")} can’t be added, such as ${name}. ${first.reason}`;
}

export function handoffDetail(offer: HandoffOffer): string {
  const folders: number = folderCount(offer);
  const oneFile: boolean = offer.items.length === 1 && folders === 0;
  return [
    folders === 0
      ? ""
      : `${folders === 1 ? "The folder is" : "Folders are"} added with everything inside.`,
    `${oneFile ? "Its original is" : "Their originals are"} erased once encrypted.`,
    leftOutMessage(offer.refused),
  ]
    .filter((sentence: string) => sentence !== "")
    .join(" ");
}

export function handoffRow(item: HandoffItem): HandoffRow {
  return {
    name: visibleText(baseName(item.path)),
    path: visibleText(item.path),
    note: item.folder ? FOLDER_NOTE : "",
    sentAs: item.sentAs === null ? "" : visibleText(item.sentAs),
  };
}

/** Asks about each waiting batch in turn, only between `open` and `close`. */
export class HandoffPrompt {
  private readonly sources: HandoffSources;
  private opened: boolean = false;
  private asking: boolean = false;
  /** A batch arrived while the last answer was being handled. */
  private again: boolean = false;

  public constructor(sources: HandoffSources) {
    this.sources = sources;
  }

  /** The vault is on screen: asks about what waited while it was locked. */
  public async open(): Promise<void> {
    this.opened = true;
    await this.ask();
  }

  /** The vault is about to lock: no question may show its paths until `open`. */
  public close(): void {
    this.opened = false;
  }

  public async ask(): Promise<void> {
    if (this.asking) {
      this.again = true;
      return;
    }
    this.asking = true;
    try {
      await this.askEach();
    } finally {
      this.asking = false;
    }
    if (!this.again) return;
    this.again = false;
    await this.ask();
  }

  private async askEach(): Promise<void> {
    while (this.opened) {
      const offer: HandoffOffer | null = await this.sources.fetchNext();
      if (offer === null || !this.isOpen() || !(await this.settle(offer))) return;
    }
  }

  /** A method, so the check is read again after an await. */
  private isOpen(): boolean {
    return this.opened;
  }

  /** False when the question closed unanswered: the batch then waits for the next unlock. */
  private async settle(offer: HandoffOffer): Promise<boolean> {
    if (offer.items.length === 0) {
      this.sources.refuse(leftOutMessage(offer.refused));
      await this.sources.decline(offer.id);
      return true;
    }
    const accepted: boolean | null = await this.sources.ask(offer);
    if (accepted === null) return false;
    await (accepted ? this.sources.accept(offer) : this.sources.decline(offer.id));
    return true;
  }
}

/** `<bdi>` keeps each name and path from reordering what is next to it. */
function itemRow(item: HandoffItem): HTMLLIElement {
  const { name, path, note, sentAs }: HandoffRow = handoffRow(item);
  const row: HTMLLIElement = element("li", "handoff-item");
  const title: HTMLElement = element("strong");
  title.append(element("bdi", "", name));
  row.append(icon(item.folder ? "folder" : "file"), title);
  if (note !== "") row.append(element("span", "", note));
  row.append(element("bdi", "handoff-path", path));
  if (sentAs !== "") {
    const sent: HTMLSpanElement = element("span", "handoff-path", "Sent as ");
    sent.append(element("bdi", "", sentAs));
    row.append(sent);
  }
  return row;
}

/**
 * Items sent from Explorer are moved in too, so the first-import sheet comes before the question.
 * Cancelling it leaves the batch waiting (null), as closing the question does.
 */
export function afterFirstImportNote(
  agree: () => Promise<boolean>,
  ask: (offer: HandoffOffer) => Promise<boolean | null>,
): (offer: HandoffOffer) => Promise<boolean | null> {
  return async (offer: HandoffOffer): Promise<boolean | null> =>
    (await agree()) ? ask(offer) : null;
}

/** Shows the items with their full paths, which leave the page with the answer. */
export async function askHandoff(offer: HandoffOffer): Promise<boolean | null> {
  const list: HTMLUListElement = required("handoff-items", HTMLUListElement);
  required("handoff-detail", HTMLElement).textContent = handoffDetail(offer);
  list.replaceChildren(...offer.items.map(itemRow));
  try {
    return await askUnlessDismissed("handoff", handoffQuestion(offer));
  } finally {
    list.replaceChildren();
  }
}

/** Says why nothing happens when a menu entry left behind opened the window (src/server.rs). */
export function showMenuOff(): void {
  if (document.documentElement.dataset["menuOff"] !== undefined) showToast(MENU_IS_OFF);
}

/** Saves the toggle's new state; a failed save puts it back. */
export async function saveToggle(
  toggle: Toggle,
  save: (enabled: boolean) => Promise<boolean>,
): Promise<void> {
  const wanted: boolean = toggle.checked;
  toggle.disabled = true;
  try {
    toggle.checked = await save(wanted);
  } catch (error: unknown) {
    toggle.checked = !wanted;
    throw error;
  } finally {
    toggle.disabled = false;
  }
}

/** Wires the Explorer setting; the returned function shows its saved state. */
export function installExplorerSetting(): () => Promise<void> {
  const toggle: HTMLInputElement = required("explorer-menu", HTMLInputElement);
  toggle.addEventListener("change", () => {
    void saveToggle(toggle, saveExplorerMenu).catch(reportError);
  });
  return async (): Promise<void> => {
    toggle.checked = await fetchExplorerMenu();
  };
}
