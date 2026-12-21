import { fetchExplorerMenu, saveExplorerMenu } from "./api.js";
import { askUnlessDismissed } from "./dialogs.js";
import { element, required } from "./dom.js";
import { baseName } from "./imports.js";
import { formatCount } from "./model.js";
import type { HandoffOffer, ImportFailure } from "./schema.js";
import { reportError } from "./toast.js";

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

export function handoffQuestion(offer: HandoffOffer): string {
  return `Add ${formatCount(offer.paths.length, "item")} to Unsorted?`;
}

/** Says which items stay out and why; empty when all can be added. */
export function leftOutMessage(refused: readonly ImportFailure[]): string {
  const [first] = refused;
  if (first === undefined) return "";
  const name = `“${baseName(first.path)}”`;
  return refused.length === 1
    ? `${name} can’t be added. ${first.reason}`
    : `${formatCount(refused.length, "item")} can’t be added, such as ${name}. ${first.reason}`;
}

export function handoffDetail(offer: HandoffOffer): string {
  const erased =
    offer.paths.length === 1
      ? "Its original is erased once encrypted."
      : "Their originals are erased once encrypted.";
  return `${erased} ${leftOutMessage(offer.refused)}`.trimEnd();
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
      const offer = await this.sources.fetchNext();
      if (offer === null || !this.isOpen() || !(await this.settle(offer))) return;
    }
  }

  /** A method, so the check is read again after an await. */
  private isOpen(): boolean {
    return this.opened;
  }

  /** False when the question closed unanswered: the batch then waits for the next unlock. */
  private async settle(offer: HandoffOffer): Promise<boolean> {
    if (offer.paths.length === 0) {
      this.sources.refuse(leftOutMessage(offer.refused));
      return true;
    }
    const accepted = await this.sources.ask(offer);
    if (accepted === null) return false;
    await (accepted ? this.sources.accept(offer) : this.sources.decline(offer.id));
    return true;
  }
}

function itemRow(path: string): HTMLLIElement {
  const row = element("li", "handoff-item");
  row.append(element("strong", "", baseName(path)), element("span", "handoff-path", path));
  return row;
}

/** Shows the items with their full paths, which leave the page with the answer. */
export async function askHandoff(offer: HandoffOffer): Promise<boolean | null> {
  const list = required("handoff-items", HTMLUListElement);
  required("handoff-detail", HTMLElement).textContent = handoffDetail(offer);
  list.replaceChildren(...offer.paths.map(itemRow));
  try {
    return await askUnlessDismissed("handoff", handoffQuestion(offer));
  } finally {
    list.replaceChildren();
  }
}

/** Saves the toggle's new state; a failed save puts it back. */
export async function saveToggle(
  toggle: Toggle,
  save: (enabled: boolean) => Promise<boolean>,
): Promise<void> {
  const wanted = toggle.checked;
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
  const toggle = required("explorer-menu", HTMLInputElement);
  toggle.addEventListener("change", () => {
    void saveToggle(toggle, saveExplorerMenu).catch(reportError);
  });
  return async (): Promise<void> => {
    toggle.checked = await fetchExplorerMenu();
  };
}
