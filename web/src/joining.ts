import { cancelJoin, confirmJoin, fetchJoin, fetchNearby, pickPaths, startJoin } from "./api.js";
import { button, element, icon, onSubmit, required, showMessage } from "./dom.js";
import { repeatInWindow } from "./idle.js";
import { joinPath, VAULT_FOLDER_NAME } from "./model.js";
import { isInOneDrive } from "./onedrive.js";
import type { JoinState, NearbyPc, Status } from "./schema.js";
import { errorMessage, reportError } from "./toast.js";

const POLL_MILLISECONDS: number = 1000;
const OTHER_PC: string = "the other device";
/** Searches, of a few seconds each, before the page says what to check. */
const PATIENT_SEARCHES: number = 5;

type Part = "choose" | "number" | "arrived";

const TITLES: Readonly<Record<Part, string>> = {
  choose: "Use a vault from another device",
  number: "Type this code on",
  arrived: "Use the vault from",
};

/** The setup step that brings the vault of another PC here: that PC, then the code to type on it,
 * then a last look before anything is written. */
export class JoinStep {
  private readonly parts: Readonly<Record<Part, HTMLElement>> = {
    choose: required("join-choose", HTMLElement),
    number: required("join-waiting", HTMLElement),
    arrived: required("join-arrived", HTMLElement),
  };
  private readonly title: HTMLElement = required("join-title", HTMLElement);
  private readonly search: HTMLElement = required("join-search", HTMLElement);
  private readonly nearby: HTMLElement = required("join-nearby", HTMLElement);
  private readonly hint: HTMLElement = required("join-hint", HTMLElement);
  private readonly steps: HTMLElement = required("join-steps", HTMLElement);
  private readonly pick: HTMLElement = required("join-pick", HTMLElement);
  private readonly looking: HTMLElement = required("join-looking", HTMLElement);
  private readonly form: HTMLFormElement = required("join-form", HTMLFormElement);
  private readonly useCode: HTMLButtonElement = required("join-use-code", HTMLButtonElement);
  private readonly code: HTMLTextAreaElement = required("join-code", HTMLTextAreaElement);
  private readonly path: HTMLElement = required("join-path", HTMLElement);
  private readonly oneDrive: HTMLElement = required("join-onedrive", HTMLElement);
  private readonly error: HTMLElement = required("join-error", HTMLElement);
  private readonly submit: HTMLButtonElement = required("join-submit", HTMLButtonElement);
  private readonly number: HTMLElement = required("join-number", HTMLElement);
  private readonly accept: HTMLButtonElement = required("join-accept", HTMLButtonElement);
  private readonly onJoined: () => void;
  private location: string = "";
  private oneDriveFolders: readonly string[] = [];
  private other: string = OTHER_PC;
  private stopRepeating: (() => void) | null = null;
  private busy: boolean = false;
  private byCode: boolean = false;
  private emptySearches: number = 0;
  /** The PCs listed now. */
  private shown: string = "";
  /** Counts the joins begun and given up, so a late answer about an earlier one is ignored. */
  private attempt: number = 0;

  public constructor(onBack: () => void, onJoined: () => void) {
    this.onJoined = onJoined;
    onSubmit(this.form, () => {
      this.start(this.code.value, OTHER_PC);
    });
    this.useCode.addEventListener("click", () => {
      this.showCodeForm(!this.byCode);
    });
    this.accept.addEventListener("click", () => {
      void this.confirm();
    });
    required("join-change", HTMLButtonElement).addEventListener("click", () => {
      void this.changeLocation().catch(this.showError);
    });
    required("join-back", HTMLButtonElement).addEventListener("click", () => {
      this.cancel();
      this.attempt += 1;
      this.stop();
      onBack();
    });
    for (const id of ["join-cancel", "join-refuse"]) {
      required(id, HTMLButtonElement).addEventListener("click", () => {
        this.cancel();
      });
    }
  }

  public reset(status: Status): void {
    this.attempt += 1;
    this.location = status.defaultLocation;
    this.oneDriveFolders = status.oneDriveFolders;
    this.renderLocation();
    this.stop();
  }

  /** Called as the step comes on screen: looks for the other PC from here. */
  public open(): void {
    this.emptySearches = 0;
    this.code.value = "";
    this.renderNearby([]);
    this.showCodeForm(false);
    this.showChoose("");
  }

  private readonly fail = (error: unknown): void => {
    this.showChoose(errorMessage(error));
  };

  /** The same words are not said again each second. */
  private readonly showError = (error: unknown): void => {
    const message: string = errorMessage(error);
    if (this.error.hidden || this.error.textContent !== message) showMessage(this.error, message);
  };

  private stop(): void {
    this.stopRepeating?.();
    this.stopRepeating = null;
  }

  /** Runs `ask` now and then each second, never twice at once. */
  private repeat(ask: () => Promise<void>): void {
    this.stop();
    let asking: boolean = false;
    const once = (): void => {
      if (asking) return;
      asking = true;
      void ask()
        .catch(reportError)
        .finally(() => {
          asking = false;
        });
    };
    this.stopRepeating = repeatInWindow(once, POLL_MILLISECONDS);
    once();
  }

  private show(part: Part): void {
    for (const [name, section] of Object.entries(this.parts)) section.hidden = name !== part;
    const names: Readonly<Record<Part, string>> = {
      choose: "",
      number: ` ${this.other}`,
      arrived: ` ${this.other}?`,
    };
    this.title.textContent = TITLES[part] + names[part];
  }

  private showChoose(message: string): void {
    this.setBusy(false);
    this.show("choose");
    showMessage(this.error, message);
    this.repeat(() => this.lookAround());
  }

  /** The code by hand, for PCs that are not on the same network. */
  private showCodeForm(shown: boolean): void {
    this.byCode = shown;
    this.form.hidden = !shown;
    this.submit.hidden = !shown;
    this.search.hidden = shown;
    this.useCode.textContent = shown
      ? "Search for the device instead"
      : "Not on the same network? Use an invitation";
    showMessage(this.error, "");
    if (shown) this.code.focus();
  }

  private async lookAround(): Promise<void> {
    const attempt: number = this.attempt;
    try {
      const found: readonly NearbyPc[] = await fetchNearby();
      if (attempt === this.attempt && !this.busy) this.renderNearby(found);
    } catch (error: unknown) {
      if (attempt === this.attempt && !this.busy) this.showError(error);
    }
  }

  private renderNearby(found: readonly NearbyPc[]): void {
    this.emptySearches = found.length > 0 ? 0 : this.emptySearches + 1;
    this.hint.hidden = this.emptySearches <= PATIENT_SEARCHES;
    const shown: string = JSON.stringify(found);
    // Rows replaced under the pointer would lose its click.
    if (shown === this.shown) return;
    this.shown = shown;
    this.steps.hidden = found.length > 0;
    this.pick.hidden = found.length === 0;
    const focused: string | null = document.activeElement?.getAttribute("data-pc") ?? null;
    this.looking.hidden = found.length > 0;
    this.nearby.replaceChildren(...found.map((pc: NearbyPc) => this.nearbyRow(pc)));
    if (focused === null) return;
    this.nearby.querySelector<HTMLButtonElement>(`[data-pc="${CSS.escape(focused)}"]`)?.focus();
  }

  private nearbyRow(pc: NearbyPc): HTMLElement {
    const row: HTMLButtonElement = button("choice nearby-pc", "", () => {
      this.start(pc.code, pc.name);
    });
    row.dataset["pc"] = pc.name;
    row.disabled = this.busy;
    const text: HTMLSpanElement = element("span", "choice-text");
    text.append(element("strong", "choice-title", pc.name));
    row.append(icon("laptop", "icon choice-icon"), text, icon("forward", "icon choice-chevron"));
    return row;
  }

  /** Gives up the join under way, if any; this PC may have its vault already. */
  private cancel(): void {
    if (!this.busy) return;
    this.attempt += 1;
    this.showChoose("");
    void cancelJoin()
      .then((join: JoinState) => {
        if (join.state === "joined") this.finish();
      })
      .catch(reportError);
  }

  private setBusy(busy: boolean): void {
    this.busy = busy;
    this.submit.disabled = busy;
    this.submit.classList.toggle("is-busy", busy);
    this.submit.setAttribute("aria-busy", String(busy));
    this.accept.disabled = false;
    for (const row of this.nearby.querySelectorAll("button")) row.disabled = busy;
  }

  private renderLocation(): void {
    this.path.textContent = joinPath(this.location, VAULT_FOLDER_NAME);
    this.oneDrive.hidden = !isInOneDrive(this.location, this.oneDriveFolders);
  }

  private async changeLocation(): Promise<void> {
    const [path]: string[] = await pickPaths("location");
    if (path === undefined) return;
    this.location = path;
    this.renderLocation();
  }

  private start(code: string, other: string): void {
    if (this.busy) return;
    this.attempt += 1;
    const attempt: number = this.attempt;
    this.other = other;
    showMessage(this.error, "");
    this.setBusy(true);
    this.stop();
    void startJoin(code, this.location)
      .then((number: string) => {
        if (attempt === this.attempt) this.showNumber(number, attempt);
      })
      .catch((error: unknown) => {
        if (attempt === this.attempt) this.fail(error);
      });
  }

  private showNumber(number: string, attempt: number): void {
    this.number.textContent = number;
    this.show("number");
    required("join-cancel", HTMLButtonElement).focus();
    this.repeat(() => this.poll(attempt));
  }

  private async poll(attempt: number): Promise<void> {
    const join: JoinState = await fetchJoin();
    // Cancelled, or ended, while this answer was on its way.
    if (attempt !== this.attempt || this.stopRepeating === null) return;
    if (join.state === "failed") this.showChoose(join.reason);
    if (join.state !== "arrived") return;
    this.stop();
    this.show("arrived");
    // The safe answer has the focus: Enter must not take in a vault no one looked at.
    required("join-refuse", HTMLButtonElement).focus();
  }

  private async confirm(): Promise<void> {
    this.accept.disabled = true;
    const attempt: number = this.attempt;
    try {
      const join: JoinState = await confirmJoin();
      // Cancelled meanwhile: the cancel tells how it ended.
      if (attempt !== this.attempt) return;
      if (join.state === "joined") this.finish();
      else this.showChoose(join.state === "failed" ? join.reason : "");
    } catch (error: unknown) {
      if (attempt === this.attempt) this.fail(error);
    }
  }

  private finish(): void {
    this.setBusy(false);
    this.stop();
    this.onJoined();
  }
}
