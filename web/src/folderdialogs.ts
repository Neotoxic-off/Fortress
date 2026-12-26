import { cancelJoin, confirmJoin, createSharedFolder, fetchJoin, startFolderJoin } from "./api.js";
import { onSubmit, required, setBusy, showMessage } from "./dom.js";
import { repeatInWindow } from "./idle.js";
import type { JoinState } from "./schema.js";
import { errorMessage, reportError } from "./toast.js";

const POLL_MILLISECONDS: number = 1000;
const NAMES_NEEDED: string = "Type a name for the folder, and yours.";
const NAME_NEEDED: string = "Type your name, so that the others know who joined.";

/** Asks for the names of a new shared folder, then makes it. */
export class NewFolderDialog {
  private readonly dialog: HTMLDialogElement = required("new-shared-dialog", HTMLDialogElement);
  private readonly name: HTMLInputElement = required("new-shared-name", HTMLInputElement);
  private readonly me: HTMLInputElement = required("new-shared-me", HTMLInputElement);
  private readonly error: HTMLElement = required("new-shared-error", HTMLElement);
  private readonly submit: HTMLButtonElement = required("new-shared-submit", HTMLButtonElement);
  private onMade: (id: string) => void = (): void => undefined;

  public constructor() {
    onSubmit(required("new-shared-form", HTMLFormElement), () => {
      void this.create();
    });
    required("new-shared-cancel", HTMLButtonElement).addEventListener("click", () => {
      this.dialog.close();
    });
  }

  /** `onMade` gets the id of the new folder. */
  public open(name: string, onMade: (id: string) => void): void {
    this.onMade = onMade;
    this.name.value = name;
    showMessage(this.error, "");
    this.dialog.showModal();
    (name === "" ? this.name : this.me).focus();
  }

  private async create(): Promise<void> {
    const [name, me]: [string, string] = [this.name.value.trim(), this.me.value.trim()];
    if (name === "" || me === "") {
      showMessage(this.error, NAMES_NEEDED);
      return;
    }
    showMessage(this.error, "");
    setBusy(this.submit, true);
    try {
      const id: string = await createSharedFolder(name, me);
      this.dialog.close();
      this.onMade(id);
    } catch (error: unknown) {
      showMessage(this.error, errorMessage(error));
    } finally {
      setBusy(this.submit, false);
    }
  }
}

type Part = "choose" | "number" | "arrived";

/** Joins a shared folder: the invitation, the code to read out, then a last look before anything
 * is written. */
export class JoinFolderDialog {
  private readonly dialog: HTMLDialogElement = required("join-shared-dialog", HTMLDialogElement);
  private readonly parts: readonly HTMLElement[] = Array.from(
    this.dialog.querySelectorAll<HTMLElement>("[data-part]"),
  );
  private readonly code: HTMLTextAreaElement = required("join-shared-code", HTMLTextAreaElement);
  private readonly me: HTMLInputElement = required("join-shared-me", HTMLInputElement);
  private readonly error: HTMLElement = required("join-shared-error", HTMLElement);
  private readonly submit: HTMLButtonElement = required("join-shared-submit", HTMLButtonElement);
  private readonly number: HTMLElement = required("join-shared-number", HTMLElement);
  private readonly accept: HTMLButtonElement = required("join-shared-accept", HTMLButtonElement);
  private readonly onJoined: () => void;
  private stopPolling: (() => void) | null = null;
  /** Counts the joins begun and given up, so a late answer about an earlier one is ignored. */
  private attempt: number = 0;
  private busy: boolean = false;

  public constructor(onJoined: () => void) {
    this.onJoined = onJoined;
    onSubmit(required("join-shared-form", HTMLFormElement), () => {
      void this.start();
    });
    this.accept.addEventListener("click", () => {
      void this.confirm();
    });
    for (const close of this.dialog.querySelectorAll("[data-close]")) {
      close.addEventListener("click", () => {
        this.dialog.close();
      });
    }
    this.dialog.addEventListener("close", () => {
      this.end();
    });
  }

  /** True while a folder is being joined, which holds off auto-lock. */
  public get isJoining(): boolean {
    return this.busy;
  }

  public open(): void {
    this.showChoose("");
    this.dialog.showModal();
    this.code.focus();
  }

  private show(part: Part): void {
    for (const section of this.parts) section.hidden = section.dataset["part"] !== part;
  }

  private showChoose(message: string): void {
    this.busy = false;
    this.stop();
    setBusy(this.submit, false);
    this.show("choose");
    showMessage(this.error, message);
  }

  private stop(): void {
    this.stopPolling?.();
    this.stopPolling = null;
  }

  private async start(): Promise<void> {
    const me: string = this.me.value.trim();
    if (me === "") {
      showMessage(this.error, NAME_NEEDED);
      return;
    }
    this.attempt += 1;
    const { attempt }: this = this;
    this.busy = true;
    showMessage(this.error, "");
    setBusy(this.submit, true);
    try {
      const number: string = await startFolderJoin(this.code.value.trim(), me);
      if (attempt === this.attempt) this.showNumber(number, attempt);
    } catch (error: unknown) {
      if (attempt === this.attempt) this.showChoose(errorMessage(error));
    }
  }

  private showNumber(number: string, attempt: number): void {
    this.number.textContent = number;
    this.show("number");
    required("join-shared-stop", HTMLButtonElement).focus();
    this.stop();
    this.stopPolling = repeatInWindow(() => {
      void this.poll(attempt).catch(reportError);
    }, POLL_MILLISECONDS);
  }

  private async poll(attempt: number): Promise<void> {
    const join: JoinState = await fetchJoin();
    // Closed, or ended, while this answer was on its way.
    if (attempt !== this.attempt || this.stopPolling === null) return;
    if (join.state === "failed") this.showChoose(join.reason);
    if (join.state !== "arrived") return;
    this.stop();
    this.accept.disabled = false;
    this.show("arrived");
    // The safe answer has the focus: Enter must not take in a folder no one looked at.
    required("join-shared-refuse", HTMLButtonElement).focus();
  }

  private async confirm(): Promise<void> {
    this.accept.disabled = true;
    const { attempt }: this = this;
    try {
      const join: JoinState = await confirmJoin();
      // Closed meanwhile: the cancel tells how it ended.
      if (attempt !== this.attempt) return;
      if (join.state === "joined") this.finish();
      else this.showChoose(join.state === "failed" ? join.reason : "");
    } catch (error: unknown) {
      if (attempt === this.attempt) this.showChoose(errorMessage(error));
    }
  }

  private finish(): void {
    this.busy = false;
    this.dialog.close();
    this.onJoined();
  }

  /** Gives up the join under way, if any; this PC may have the folder already. */
  private end(): void {
    this.attempt += 1;
    this.stop();
    this.code.value = "";
    this.number.textContent = "";
    if (!this.busy) return;
    this.busy = false;
    void cancelJoin()
      .then((join: JoinState) => {
        if (join.state === "joined") this.onJoined();
      })
      .catch(reportError);
  }
}
