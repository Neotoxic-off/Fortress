import { answerPairing, cancelPairing, fetchSync } from "./api.js";
import { CodeEntry } from "./codeentry.js";
import type { PairingStep, PairingView } from "./devices.js";
import { nameNodes, required, setBusy, showMessage } from "./dom.js";
import { MINUTE_MILLISECONDS, repeatInWindow } from "./idle.js";
import type { PairingState, SyncStatus } from "./schema.js";
import type { Space } from "./space.js";
import { errorMessage, reportError, showToast } from "./toast.js";

/** What is joined, and by whom. */
export interface PairingTarget {
  /** Picks the steps the dialog lists. */
  readonly kind: "pc" | "person";
  readonly space: Space;
  /** Makes the invitation. */
  readonly invite: () => Promise<string>;
  readonly view: (pairing: PairingState) => PairingView;
  /** The toast once the invitation is copied. */
  readonly copied: string;
  readonly onEnd: () => void;
}

const PAIRING_POLL_MILLISECONDS: number = 1000;
const CLOSE_LABELS: Readonly<Record<PairingStep, string>> = {
  waiting: "Cancel",
  asking: "Cancel",
  sending: "Cancel",
  added: "Done",
  failed: "Close",
};

/** How long an invitation lasts, and holds off auto-lock (CODE_LIFE in sync/src/pairing.rs). */
const INVITATION_MILLISECONDS: number = 10 * MINUTE_MILLISECONDS;

/** A part of the dialog is for one step, and may be for one kind of target only. */
function isShownFor(part: HTMLElement, step: PairingStep, kind: PairingTarget["kind"]): boolean {
  return part.dataset["step"] === step && (part.dataset["for"] ?? kind) === kind;
}

/** Lets a PC into the vault, or a person into a shared folder: what to do on the other side, then
 * the code shown there, then how it ended. */
export class PairingDialog {
  private readonly dialog: HTMLDialogElement = required("pair-dialog", HTMLDialogElement);
  private readonly title: HTMLElement = required("pair-title", HTMLElement);
  private readonly message: HTMLElement = required("pair-message", HTMLElement);
  private readonly name: HTMLElement = required("pair-name", HTMLElement);
  private readonly error: HTMLElement = required("pair-error", HTMLElement);
  private readonly decline: HTMLButtonElement = required("pair-decline", HTMLButtonElement);
  private readonly retry: HTMLButtonElement = required("pair-retry", HTMLButtonElement);
  private readonly closeButton: HTMLButtonElement = required("pair-close", HTMLButtonElement);
  private readonly parts: readonly HTMLElement[] = Array.from(
    this.dialog.querySelectorAll<HTMLElement>("[data-step]"),
  );
  private readonly digits: CodeEntry = new CodeEntry(
    required("pair-digits", HTMLInputElement),
    (digits: string) => {
      void this.enter(digits);
    },
  );
  private target: PairingTarget | null = null;
  private code: string = "";
  private step: PairingStep | null = null;
  private stopPolling: (() => void) | null = null;
  private invitedUntil: number = 0;
  /** Counts the times the dialog closed, so a code that comes after that is taken back. */
  private closings: number = 0;

  public constructor() {
    this.decline.addEventListener("click", () => {
      void this.refuse().catch(reportError);
    });
    this.retry.addEventListener("click", () => {
      void this.tryAgain().catch(reportError);
    });
    this.closeButton.addEventListener("click", () => {
      this.dialog.close();
    });
    for (const id of ["pair-copy", "pair-copy-person"]) {
      required(id, HTMLButtonElement).addEventListener("click", () => {
        void this.copyCode().catch(reportError);
      });
    }
    this.dialog.addEventListener("close", () => {
      this.end();
    });
  }

  /** True while someone may join, which holds off auto-lock. */
  public get isAdding(): boolean {
    return this.stopPolling !== null && Date.now() < this.invitedUntil;
  }

  public async open(target: PairingTarget): Promise<void> {
    this.target = target;
    if (await this.invite(target)) this.dialog.showModal();
  }

  private async copyCode(): Promise<void> {
    if (this.target === null) return;
    await navigator.clipboard.writeText(this.code);
    showToast(this.target.copied);
  }

  private async refuse(): Promise<void> {
    if (this.target === null) return;
    await answerPairing(this.target.space, null);
    await this.poll();
  }

  /** False when the dialog closed meanwhile. */
  private async invite(target: PairingTarget): Promise<boolean> {
    const closings: number = this.closings;
    const invitedUntil: number = Date.now() + INVITATION_MILLISECONDS;
    const code: string = await target.invite();
    let sync: SyncStatus;
    try {
      sync = await fetchSync(target.space);
    } catch (error: unknown) {
      await cancelPairing(target.space);
      throw error;
    }
    if (closings !== this.closings) {
      await cancelPairing(target.space);
      return false;
    }
    this.code = code;
    this.invitedUntil = invitedUntil;
    this.step = null;
    this.show(target, sync.pairing);
    this.stop();
    this.stopPolling = repeatInWindow(() => {
      void this.poll().catch(reportError);
    }, PAIRING_POLL_MILLISECONDS);
    return true;
  }

  /** Only when the user asks: a code made again by itself would let a stranger guess on. */
  private async tryAgain(): Promise<void> {
    if (this.target === null) return;
    setBusy(this.retry, true);
    try {
      if (await this.invite(this.target)) this.closeButton.focus();
    } finally {
      setBusy(this.retry, false);
    }
  }

  private async poll(): Promise<void> {
    const { target }: this = this;
    if (target === null) return;
    const { pairing }: SyncStatus = await fetchSync(target.space);
    if (this.dialog.open && target === this.target) this.show(target, pairing);
  }

  private show(target: PairingTarget, pairing: PairingState): void {
    const view: PairingView = target.view(pairing);
    if (view.step === this.step) return;
    this.step = view.step;
    this.dialog.dataset["shown"] = view.step;
    this.title.textContent = view.title;
    this.message.textContent = view.message;
    this.name.replaceChildren(...nameNodes(view.name ?? ""));
    this.name.hidden = view.name === null;
    showMessage(this.error, "");
    for (const part of this.parts) part.hidden = !isShownFor(part, view.step, target.kind);
    this.closeButton.hidden = view.step === "asking";
    this.closeButton.textContent = CLOSE_LABELS[view.step];
    this.closeButton.classList.toggle("primary", view.step === "added");
    this.closeButton.classList.toggle("secondary", view.step !== "added");
    // The digits are gone, and the focus with them.
    if (view.step === "asking") this.digits.reset();
    else if (view.step !== "waiting" && this.dialog.open) this.closeButton.focus();
    if (view.step === "added" || view.step === "failed") this.stop();
  }

  private async enter(digits: string): Promise<void> {
    if (this.target === null) return;
    this.digits.hold();
    showMessage(this.error, "");
    try {
      await answerPairing(this.target.space, digits);
    } catch (error: unknown) {
      this.digits.reset();
      showMessage(this.error, errorMessage(error));
    }
    await this.poll().catch(reportError);
  }

  private stop(): void {
    this.stopPolling?.();
    this.stopPolling = null;
  }

  /** Takes the code back, whether it was used or not: a vault without another PC then leaves the
   * network at once. */
  private end(): void {
    this.stop();
    this.closings += 1;
    this.code = "";
    const { target }: this = this;
    this.target = null;
    if (target !== null) void cancelPairing(target.space).then(target.onEnd).catch(reportError);
  }
}
