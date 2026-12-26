import { ActivitySheet } from "./activity.js";
import { changeRole, fetchPeople, invitePerson, renameMe, renameSharedFolder } from "./api.js";
import { confirmRemovePerson } from "./dialogs.js";
import { button, element, icon, nameElement, onSubmit, required, showMessage } from "./dom.js";
import { visibleText } from "./model.js";
import type { PairingDialog } from "./pairing.js";
import type { PairingState, Person, Role } from "./schema.js";
import {
  invitationView,
  offeredRoles,
  type OpenFolder,
  personDetail,
  personName,
  ROLE_LABELS,
} from "./shared.js";
import { errorMessage } from "./toast.js";

/** What the sheet asks of the rest of the page. */
export interface PeopleHost {
  readonly pairing: PairingDialog;
  /** A name or a role changed. */
  readonly onChange: () => void;
  readonly leave: (folder: OpenFolder) => void;
}

function isRole(value: string): value is Role {
  return Object.hasOwn(ROLE_LABELS, value);
}

/** Who takes part in a shared folder, what each may do, and inviting one more. */
export class PeopleSheet {
  private readonly dialog: HTMLDialogElement = required("people-dialog", HTMLDialogElement);
  private readonly title: HTMLElement = required("people-title", HTMLElement);
  private readonly list: HTMLElement = required("people-list", HTMLElement);
  private readonly invitation: HTMLFormElement = required("people-invite", HTMLFormElement);
  private readonly role: HTMLSelectElement = required("people-role", HTMLSelectElement);
  private readonly folderField: HTMLElement = required("people-folder-field", HTMLElement);
  private readonly folderName: HTMLInputElement = required("people-folder", HTMLInputElement);
  private readonly myName: HTMLInputElement = required("people-me", HTMLInputElement);
  private readonly error: HTMLElement = required("people-error", HTMLElement);
  private readonly activity: ActivitySheet = new ActivitySheet();
  private readonly host: PeopleHost;
  private folder: OpenFolder | null = null;
  private people: readonly Person[] = [];

  public constructor(host: PeopleHost) {
    this.host = host;
    onSubmit(this.invitation, () => {
      this.run(() => this.invite());
    });
    onSubmit(required("people-names", HTMLFormElement), () => {
      this.run(() => this.finish());
    });
    required("people-activity", HTMLButtonElement).addEventListener("click", () => {
      const { folder }: this = this;
      if (folder !== null) this.run(() => this.activity.open(folder));
    });
    required("people-leave", HTMLButtonElement).addEventListener("click", () => {
      const { folder }: this = this;
      this.dialog.close();
      if (folder !== null) this.host.leave(folder);
    });
    this.dialog.addEventListener("close", () => {
      this.forget();
    });
  }

  public async open(folder: OpenFolder): Promise<void> {
    const people: Person[] = await fetchPeople(folder.id);
    this.folder = folder;
    this.people = people;
    this.title.textContent = `People in “${visibleText(folder.name)}”`;
    this.folderName.value = folder.name;
    this.myName.value = this.me()?.name ?? "";
    showMessage(this.error, "");
    this.render();
    if (!this.dialog.open) this.dialog.showModal();
  }

  /** Names stay out of the page once the sheet closes. */
  private forget(): void {
    this.folder = null;
    this.people = [];
    this.title.textContent = "";
    this.list.replaceChildren();
    this.folderName.value = "";
    this.myName.value = "";
  }

  private me(): Person | undefined {
    return this.people.find((person: Person) => person.isMe);
  }

  /** Shows a failure in the sheet: a toast would be behind it. */
  private run(action: () => Promise<void>): void {
    showMessage(this.error, "");
    void action().catch((error: unknown) => {
      showMessage(this.error, errorMessage(error));
    });
  }

  private async reload(): Promise<void> {
    const { folder }: this = this;
    if (folder === null) return;
    const people: Person[] = await fetchPeople(folder.id);
    if (folder !== this.folder) return;
    this.people = people;
    this.render();
  }

  private render(): void {
    const isOwner: boolean = this.me()?.role === "owner";
    this.invitation.hidden = !isOwner;
    this.folderField.hidden = !isOwner;
    this.list.replaceChildren(
      ...this.people
        .filter((person: Person) => person.role !== null)
        .map((person: Person) => this.row(person)),
    );
  }

  private row(person: Person): HTMLElement {
    const row: HTMLDivElement = element("div", "settings-row");
    const text: HTMLDivElement = element("div", "settings-row-text");
    text.append(nameElement("p", "settings-row-title", personName(person)));
    const detail: string = personDetail(person);
    if (detail !== "") text.append(element("p", "settings-row-detail", detail));
    row.append(icon("people", "icon device-icon"), text, this.control(person));
    return row;
  }

  private control(person: Person): HTMLElement {
    const control: HTMLDivElement = element("div", "settings-control");
    const me: Person | undefined = this.me();
    const offered: readonly Role[] = me === undefined ? [] : offeredRoles(me, person);
    if (offered.length === 0) {
      const role: string = person.role === null ? "" : ROLE_LABELS[person.role];
      control.append(element("span", "settings-row-detail", role));
      return control;
    }
    control.append(
      this.roleChoice(person, offered),
      button("button secondary small", "Remove…", () => {
        this.run(() => this.remove(person));
      }),
    );
    return control;
  }

  private roleChoice(person: Person, offered: readonly Role[]): HTMLSelectElement {
    const choice: HTMLSelectElement = element("select");
    choice.setAttribute("aria-label", `What ${visibleText(personName(person))} may do`);
    choice.append(
      ...offered.map((role: Role) => {
        const option: HTMLOptionElement = element("option", "", ROLE_LABELS[role]);
        option.value = role;
        option.selected = role === person.role;
        return option;
      }),
    );
    choice.addEventListener("change", () => {
      const role: string = choice.value;
      if (isRole(role)) this.run(() => this.change(person, role));
    });
    return choice;
  }

  /** The list is read again whatever happened, so it never shows a role that was refused. */
  private async change(person: Person, role: Role | null): Promise<void> {
    if (this.folder === null) return;
    try {
      await changeRole(this.folder.id, person.id, role);
    } finally {
      await this.reload();
    }
  }

  private async remove(person: Person): Promise<void> {
    if (!(await confirmRemovePerson(`Remove “${visibleText(personName(person))}”?`))) return;
    await this.change(person, null);
  }

  private async invite(): Promise<void> {
    const { folder }: this = this;
    const role: string = this.role.value;
    if (folder === null || !isRole(role)) return;
    await this.host.pairing.open({
      kind: "person",
      space: folder.id,
      invite: () => invitePerson(folder.id, role),
      view: (pairing: PairingState) => invitationView(pairing, folder.name),
      copied: "Invitation copied. Send it to them.",
      onEnd: (): void => {
        this.run(() => this.reload());
      },
    });
  }

  /** Done saves the names that changed; one that is refused keeps the sheet open. */
  private async finish(): Promise<void> {
    const { folder }: this = this;
    if (folder === null) return;
    const [name, me]: [string, string] = [this.folderName.value.trim(), this.myName.value.trim()];
    const renamed: boolean = !this.folderField.hidden && name !== folder.name;
    if (renamed) await renameSharedFolder(folder.id, name);
    if (me !== (this.me()?.name ?? "")) await renameMe(folder.id, me);
    this.dialog.close();
    if (renamed) this.host.onChange();
  }
}
