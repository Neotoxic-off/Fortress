import { checkForUpdate, fetchUpdate, installUpdate } from "./api.js";
import { required, showProgress } from "./dom.js";
import { parseMarkdown, renderMarkdown } from "./markdown.js";
import { leavePane, showPane } from "./panes.js";
import { onPhone, tellApp } from "./phone.js";
import { RemainingTime, remainingText } from "./remaining.js";
import type { UpdateStatus } from "./schema.js";
import { sendToWindow } from "./titlebar.js";
import { reportError, showToast } from "./toast.js";

const POLL_MILLISECONDS: number = 500;
const GET_ON_PHONE: string = "Get It on GitHub";
const NO_NOTES: string = "This release has no notes.";
const BUSY: string = "Fortress is still working on your files. Restart once it is done.";

/** What the one button of an update does next. */
export type UpdateAction = "check" | "install" | "restart";

const ACTION_LABELS: Readonly<Record<UpdateAction, string>> = {
  check: "Check Now",
  install: "Update Now",
  restart: "Restart Now",
};

/** Null while the server is at work: there is nothing to press. */
export function updateAction(status: UpdateStatus): UpdateAction | null {
  switch (status.state) {
    case "checking":
    case "installing":
      return null;
    case "available":
      return "install";
    case "installed":
      return "restart";
    default:
      return "check";
  }
}

/** Where the update stands; `left` is the time the download still takes, or empty. */
export function statusText(status: UpdateStatus, left: string): string {
  switch (status.state) {
    case "idle":
      return "";
    case "checking":
      return "Checking for updates…";
    case "upToDate":
      return "Fortress is up to date.";
    case "available":
      return `Fortress ${status.version} is available.`;
    case "installing":
      if (downloadRatio(status) === 1) return "Installing…";
      return left === "" ? "Downloading…" : `Downloading… ${left}`;
    case "installed":
      return `Fortress ${status.version} is ready. Restart to use it.`;
    case "failed":
      return status.message;
  }
}

/** From 0 to 1 while an update downloads; null when no bar shows. */
export function downloadRatio(status: UpdateStatus): number | null {
  if (status.state !== "installing") return null;
  return status.totalBytes === 0 ? 0 : status.doneBytes / status.totalBytes;
}

/** True while the server is still working on it, so the page asks again. */
export function isRunning(status: UpdateStatus): boolean {
  return updateAction(status) === null;
}

/** A place that shows the update: its line, its bar and its button (`<prefix>-…` in index.html). */
class UpdateView {
  private readonly line: HTMLElement;
  private readonly bar: HTMLElement;
  private readonly fill: HTMLElement;
  private readonly button: HTMLButtonElement;

  public constructor(prefix: string, onPress: () => void) {
    this.line = required(`${prefix}-text`, HTMLElement);
    this.bar = required(`${prefix}-bar`, HTMLElement);
    this.fill = required(`${prefix}-meter`, HTMLElement);
    this.button = required(`${prefix}-button`, HTMLButtonElement);
    this.button.addEventListener("click", onPress);
  }

  public show(status: UpdateStatus, left: string): void {
    const action: UpdateAction | null = updateAction(status);
    const ratio: number | null = downloadRatio(status);
    this.line.textContent = statusText(status, left);
    this.bar.hidden = ratio === null;
    showProgress(this.fill, ratio ?? 0);
    this.button.hidden = action === null;
    if (action === null) return;
    this.button.textContent =
      action === "install" && onPhone() ? GET_ON_PHONE : ACTION_LABELS[action];
  }
}

/** The sidebar notice, the What’s New page with the patch notes, and Updates in Settings. */
export class UpdateMonitor {
  private status: UpdateStatus = { state: "idle" };
  private polling: boolean = false;
  private shownNotes: string | null = null;
  private readonly remaining: RemainingTime = new RemainingTime();
  private readonly isBusy: () => boolean;
  private readonly notice: HTMLElement = required("update-notice", HTMLElement);
  private readonly title: HTMLElement = required("update-title", HTMLElement);
  private readonly notes: HTMLElement = required("update-notes", HTMLElement);
  private readonly views: readonly UpdateView[];

  /** `isBusy` says whether a job runs that a restart would cut short. */
  public constructor(isBusy: () => boolean) {
    this.isBusy = isBusy;
    this.views = ["update-notice", "update-page", "update-settings"].map(
      (prefix: string) =>
        new UpdateView(prefix, () => {
          this.act();
        }),
    );
  }

  public install(): void {
    required("update-notes-button", HTMLButtonElement).addEventListener("click", () => {
      showPane("update");
    });
    required("update-close", HTMLButtonElement).addEventListener("click", () => {
      this.close();
    });
  }

  public async refresh(): Promise<void> {
    this.show(await fetchUpdate());
  }

  private act(): void {
    switch (updateAction(this.status)) {
      case "check":
        void this.run(checkForUpdate);
        return;
      case "install":
        // Android installs an update itself, from the file of the release.
        if (onPhone()) tellApp("releases", "");
        else void this.run(installUpdate);
        return;
      case "restart":
        if (this.isBusy()) showToast(BUSY);
        else sendToWindow("restart");
        return;
      case null:
        return;
    }
  }

  private async run(action: () => Promise<UpdateStatus>): Promise<void> {
    try {
      this.show(await action());
    } catch (error: unknown) {
      reportError(error);
    }
  }

  private show(status: UpdateStatus): void {
    // The sidebar notice goes away with the offer, so the reason needs another place.
    if (status.state === "failed" && this.status.state === "installing")
      showToast(status.message, "error");
    this.status = status;
    this.render();
    if (isRunning(status)) this.poll();
  }

  private poll(): void {
    if (this.polling) return;
    this.polling = true;
    window.setTimeout(() => {
      this.polling = false;
      void this.refresh().catch(reportError);
    }, POLL_MILLISECONDS);
  }

  private timeLeft(): string {
    if (this.status.state !== "installing") return "";
    const { doneBytes, totalBytes }: { doneBytes: number; totalBytes: number } = this.status;
    return remainingText(this.remaining.record(Date.now(), doneBytes, totalBytes));
  }

  private render(): void {
    const left: string = this.timeLeft();
    for (const view of this.views) view.show(this.status, left);
    this.notice.hidden = !("notes" in this.status);
    // A failed install keeps the page open with its message, also while it looks again.
    if (this.status.state === "failed" || this.status.state === "checking") return;
    if (!("notes" in this.status)) {
      this.close();
      return;
    }
    this.title.textContent = `What’s New in Fortress ${this.status.version}`;
    this.renderNotes(this.status.notes);
  }

  /** The notes come from the release page, so they render as inert Markdown, and only once. */
  private renderNotes(notes: string): void {
    if (notes === this.shownNotes) return;
    this.shownNotes = notes;
    this.notes.replaceChildren(
      renderMarkdown(parseMarkdown(notes.trim() === "" ? NO_NOTES : notes)),
    );
  }

  private close(): void {
    leavePane("update");
  }
}
