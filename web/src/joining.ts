import { cancelJoin, fetchJoin, pickPaths, startJoin } from "./api.js";
import { onSubmit, required, showMessage } from "./dom.js";
import { repeatInWindow } from "./idle.js";
import { joinPath, VAULT_FOLDER_NAME } from "./model.js";
import { isInOneDrive } from "./onedrive.js";
import type { JoinState, Status } from "./schema.js";
import { errorMessage, reportError } from "./toast.js";

const POLL_MILLISECONDS: number = 1000;

/** The setup step that brings the vault of another PC here: the code, then the number. */
export class JoinStep {
  private readonly form: HTMLFormElement = required("join-form", HTMLFormElement);
  private readonly waiting: HTMLElement = required("join-waiting", HTMLElement);
  private readonly code: HTMLTextAreaElement = required("join-code", HTMLTextAreaElement);
  private readonly path: HTMLElement = required("join-path", HTMLElement);
  private readonly oneDrive: HTMLElement = required("join-onedrive", HTMLElement);
  private readonly error: HTMLElement = required("join-error", HTMLElement);
  private readonly submit: HTMLButtonElement = required("join-submit", HTMLButtonElement);
  private readonly number: HTMLElement = required("join-number", HTMLElement);
  private readonly onJoined: () => void;
  private location: string = "";
  private oneDriveFolders: readonly string[] = [];
  private stopPolling: (() => void) | null = null;
  /** Counts the codes used and given up, so a late answer about an earlier one is ignored. */
  private attempt: number = 0;

  public constructor(onBack: () => void, onJoined: () => void) {
    this.onJoined = onJoined;
    onSubmit(this.form, () => {
      void this.start().catch(this.fail);
    });
    required("join-change", HTMLButtonElement).addEventListener("click", () => {
      void this.changeLocation().catch(this.fail);
    });
    required("join-back", HTMLButtonElement).addEventListener("click", () => {
      this.cancel();
      onBack();
    });
    required("join-cancel", HTMLButtonElement).addEventListener("click", () => {
      this.cancel();
    });
  }

  public reset(status: Status): void {
    this.attempt += 1;
    this.location = status.defaultLocation;
    this.oneDriveFolders = status.oneDriveFolders;
    this.code.value = "";
    this.renderLocation();
    this.showForm("");
  }

  private readonly fail = (error: unknown): void => {
    this.showForm(errorMessage(error));
  };

  /** Gives up the join under way, if any; this PC may have its vault already. */
  private cancel(): void {
    if (!this.submit.disabled) return;
    this.attempt += 1;
    this.showForm("");
    void cancelJoin()
      .then((join: JoinState) => {
        if (join.state === "joined") this.onJoined();
      })
      .catch(this.fail);
  }

  private showForm(message: string): void {
    this.stopPolling?.();
    this.stopPolling = null;
    this.form.hidden = false;
    this.waiting.hidden = true;
    this.setBusy(false);
    showMessage(this.error, message);
  }

  private setBusy(busy: boolean): void {
    this.submit.disabled = busy;
    this.submit.classList.toggle("is-busy", busy);
    this.submit.setAttribute("aria-busy", String(busy));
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

  private async start(): Promise<void> {
    if (this.submit.disabled) return;
    this.attempt += 1;
    const attempt: number = this.attempt;
    showMessage(this.error, "");
    this.setBusy(true);
    try {
      this.showNumber(await startJoin(this.code.value, this.location), attempt);
    } catch (error: unknown) {
      if (attempt === this.attempt) this.fail(error);
    }
  }

  private showNumber(number: string, attempt: number): void {
    if (attempt !== this.attempt) return;
    this.number.textContent = number;
    this.code.value = "";
    this.form.hidden = true;
    this.waiting.hidden = false;
    required("join-cancel", HTMLButtonElement).focus();
    this.stopPolling = repeatInWindow(() => {
      void this.poll(attempt).catch(reportError);
    }, POLL_MILLISECONDS);
  }

  private async poll(attempt: number): Promise<void> {
    const join: JoinState = await fetchJoin();
    // Cancelled, or ended, while this answer was on its way.
    if (attempt !== this.attempt || this.stopPolling === null) return;
    if (join.state === "failed") this.showForm(join.reason);
    if (join.state !== "joined") return;
    this.showForm("");
    this.onJoined();
  }
}
