import { checkForUpdate, fetchUpdate, installUpdate } from "./api.js";
import { required } from "./dom.js";
import { parseMarkdown, renderMarkdown } from "./markdown.js";
import type { UpdateStatus } from "./schema.js";
import { reportError } from "./toast.js";

const POLL_MS: number = 1000;
const NO_NOTES: string = "This release has no notes.";

/** What the sidebar says about an update; null when there is nothing to say. */
export function noticeText(status: UpdateStatus): string | null {
  switch (status.state) {
    case "available":
      return `Fortress ${status.version} is available.`;
    case "installing":
      return `Installing Fortress ${status.version}…`;
    case "installed":
      return `Fortress ${status.version} opens the next time you start Fortress.`;
    default:
      return null;
  }
}

/** Where the update stands, for Settings and the What’s New tab. */
export function statusText(status: UpdateStatus): string {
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
      return `Downloading and checking Fortress ${status.version}…`;
    case "installed":
      return `Fortress ${status.version} is installed. It opens the next time you start Fortress.`;
    case "failed":
      return status.message;
  }
}

/** True while the server is still working on it, so the page asks again. */
export function isRunning(status: UpdateStatus): boolean {
  return status.state === "checking" || status.state === "installing";
}

/** The sidebar notice, the What’s New tab with the patch notes, and Check Now in Settings. */
export class UpdateMonitor {
  private status: UpdateStatus = { state: "idle" };
  private polling: boolean = false;
  private shownNotes: string | null = null;
  private readonly notice: HTMLElement = required("update-notice", HTMLElement);
  private readonly noticeLine: HTMLElement = required("update-notice-text", HTMLElement);
  private readonly view: HTMLElement = required("update-view", HTMLElement);
  private readonly browserPane: HTMLElement = required("browser-pane", HTMLElement);
  private readonly title: HTMLElement = required("update-title", HTMLElement);
  private readonly stateLine: HTMLElement = required("update-state", HTMLElement);
  private readonly notes: HTMLElement = required("update-notes", HTMLElement);
  private readonly installButton: HTMLButtonElement = required("update-install", HTMLButtonElement);
  private readonly settingsLine: HTMLElement = required("update-settings-status", HTMLElement);

  public install(): void {
    required("update-notice-button", HTMLButtonElement).addEventListener("click", () => {
      this.open();
    });
    required("update-close", HTMLButtonElement).addEventListener("click", () => {
      this.close();
    });
    required("update-check-button", HTMLButtonElement).addEventListener("click", () => {
      void this.run(checkForUpdate);
    });
    this.installButton.addEventListener("click", () => {
      void this.run(installUpdate);
    });
    for (const id of ["library-nav", "folder-tree"]) {
      required(id, HTMLElement).addEventListener("click", () => {
        this.close();
      });
    }
  }

  public async refresh(): Promise<void> {
    this.show(await fetchUpdate());
  }

  private async run(action: () => Promise<UpdateStatus>): Promise<void> {
    try {
      this.show(await action());
    } catch (error: unknown) {
      reportError(error);
    }
  }

  private show(status: UpdateStatus): void {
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
    }, POLL_MS);
  }

  private render(): void {
    const notice: string | null = noticeText(this.status);
    this.notice.hidden = notice === null;
    this.noticeLine.textContent = notice ?? "";
    this.settingsLine.textContent = statusText(this.status);
    this.stateLine.textContent = statusText(this.status);
    this.installButton.hidden = this.status.state !== "available";
    // A failed install keeps the tab open, its message in place of the progress.
    if (this.status.state === "failed") return;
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

  private open(): void {
    this.view.hidden = false;
    this.browserPane.hidden = true;
  }

  private close(): void {
    this.view.hidden = true;
    this.browserPane.hidden = false;
  }
}
