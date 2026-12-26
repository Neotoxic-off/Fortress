import { fetchActivity } from "./api.js";
import { element, nameElement, required } from "./dom.js";
import { formatCount, visibleText } from "./model.js";
import type { Deed } from "./schema.js";
import type { OpenFolder } from "./shared.js";

/** “sunset.jpg” and 3 more items. */
function things(deed: Deed): string {
  if (deed.subject === null) return formatCount(deed.count, "item");
  const first: string = `“${visibleText(deed.subject)}”`;
  return deed.count === 1 ? first : `${first} and ${formatCount(deed.count - 1, "more item")}`;
}

function deedWords(deed: Deed): string {
  const person: string = visibleText(deed.subject ?? "someone");
  switch (deed.action) {
    case "added":
      return `added ${things(deed)}`;
    case "renamed":
      return deed.count === 1 ? `renamed an item to ${things(deed)}` : `renamed ${things(deed)}`;
    case "moved":
      return `moved ${things(deed)}`;
    case "trashed":
      return `moved ${things(deed)} to the Trash`;
    case "putBack":
      return `put back ${things(deed)}`;
    case "deleted":
      return `deleted ${things(deed)} for good`;
    case "letIn":
      return `let in ${person}`;
    case "changedRole":
      return `changed what ${person} may do`;
    case "removed":
      return `removed ${person}`;
    case "namedFolder":
      return `named the folder ${things(deed)}`;
  }
}

/** Marc added “sunset.jpg” and 3 more items */
export function deedText(deed: Deed): string {
  const who: string = deed.isMe ? "You" : visibleText(deed.who ?? "Someone");
  return `${who} ${deedWords(deed)}`;
}

/** What people did in a shared folder. */
export class ActivitySheet {
  private readonly dialog: HTMLDialogElement = required("activity-dialog", HTMLDialogElement);
  private readonly title: HTMLElement = required("activity-title", HTMLElement);
  private readonly list: HTMLElement = required("activity-list", HTMLElement);
  private readonly when: Intl.DateTimeFormat = new Intl.DateTimeFormat(undefined, {
    dateStyle: "medium",
    timeStyle: "short",
  });

  public constructor() {
    // Names stay out of the page once the sheet closes.
    this.dialog.addEventListener("close", () => {
      this.title.textContent = "";
      this.list.replaceChildren();
    });
  }

  public async open(folder: OpenFolder): Promise<void> {
    const deeds: Deed[] = await fetchActivity(folder.id);
    this.title.textContent = `Activity in “${visibleText(folder.name)}”`;
    this.list.replaceChildren(...deeds.map((deed: Deed) => this.row(deed)));
    if (!this.dialog.open) this.dialog.showModal();
  }

  private row(deed: Deed): HTMLElement {
    const row: HTMLLIElement = element("li", "settings-row");
    const text: HTMLDivElement = element("div", "settings-row-text");
    text.append(
      nameElement("p", "settings-row-title", deedText(deed)),
      element("p", "settings-row-detail", this.when.format(deed.at)),
    );
    row.append(text);
    return row;
  }
}
