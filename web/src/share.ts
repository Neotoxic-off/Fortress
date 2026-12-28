import { fetchShareProgress, openPackage, pickPaths, startSeal } from "./api.js";
import type { ShareControl } from "./contracts.js";
import { required } from "./dom.js";
import { type PanelCopy, ProgressPanel } from "./imports.js";
import { formatCount, type ImportSummary, type NodeId, progressRatio } from "./model.js";
import type { ImportProgress, SealStarted } from "./schema.js";
import { tellApp } from "./phone.js";
import { errorMessage, reportError } from "./toast.js";

/** "Shared – 2026-12-21", in the user's own date: the folder an opened package goes into. */
export function sharedFolderName(date: Date): string {
  const month: string = String(date.getMonth() + 1).padStart(2, "0");
  const day: string = String(date.getDate()).padStart(2, "0");
  return `Shared – ${String(date.getFullYear())}-${month}-${day}`;
}

/** "Sealing 2 of 5 files…" or "Opening 2 of 5 files…" while running. */
export function describeShare(sealing: boolean, progress: ImportProgress): ImportSummary {
  const done: string = progress.doneFiles.toLocaleString("en-US");
  const total: string = formatCount(progress.totalFiles, "file");
  const running: string = sealing ? `Sealing ${done} of ${total}…` : `Opening ${done} of ${total}…`;
  const ended: string = sealing ? "Share package sealed" : "Share package opened";
  return {
    title: progress.running ? running : ended,
    detail: sealing
      ? "Each file is encrypted again for the passphrase."
      : "Each file is checked, then encrypted into your vault.",
    ratio: progressRatio(progress),
  };
}

export function sharedMessage(sealing: boolean, progress: ImportProgress): string {
  const files: string = formatCount(progress.totalFiles, "file");
  return sealing
    ? `Sealed ${files} into a share package.`
    : `Added ${files} from the share package.`;
}

/** Locks, then hides `hide`'s secrets; a refused lock (a package is still sealed) hides nothing. */
export async function lockThenHide(lock: () => Promise<void>, hide: () => void): Promise<void> {
  await lock();
  hide();
}

/** `run`, ignored while a previous call has not settled, so a double submit sends one request. */
export function oneAtATime(run: () => Promise<void>): () => Promise<void> {
  let pending: boolean = false;
  return async (): Promise<void> => {
    if (pending) return;
    pending = true;
    try {
      await run();
    } finally {
      pending = false;
    }
  };
}

/** Share as Package… and Open Share Package…, followed in the share panel. */
export class ShareMonitor implements ShareControl {
  private readonly keyDialog: HTMLDialogElement = required("share-key-dialog", HTMLDialogElement);
  private readonly key: HTMLElement = required("share-key", HTMLElement);
  private readonly openDialog: HTMLDialogElement = required("share-open-dialog", HTMLDialogElement);
  private readonly passphrase: HTMLInputElement = required("share-passphrase", HTMLInputElement);
  private readonly error: HTMLElement = required("share-error", HTMLElement);
  private readonly submitButton: HTMLButtonElement = required(
    "share-open-submit",
    HTMLButtonElement,
  );
  private readonly submitOnce: () => Promise<void> = oneAtATime(() => this.submit());
  private readonly panel: ProgressPanel;
  private sealing: boolean = true;
  private packagePath: string = "";
  private destination: string = "";

  public constructor(refresh: () => Promise<void>) {
    const copy: PanelCopy = {
      describe: (progress: ImportProgress): ImportSummary => describeShare(this.sealing, progress),
      done: (progress: ImportProgress): string => sharedMessage(this.sealing, progress),
      failedTitle: "Some items weren’t shared",
      finished: (): void => {
        if (this.sealing) tellApp("exported", this.destination);
        else tellApp("picked", JSON.stringify([this.packagePath]));
      },
    };
    this.panel = new ProgressPanel("share", copy, () =>
      this.sealing ? Promise.resolve() : refresh(),
    );
    this.install();
  }

  private install(): void {
    required("share-key-done", HTMLButtonElement).addEventListener("click", () => {
      this.keyDialog.close();
    });
    this.keyDialog.addEventListener("close", () => {
      this.key.textContent = "";
    });
    required("share-open-cancel", HTMLButtonElement).addEventListener("click", () => {
      this.openDialog.close();
    });
    this.openDialog.addEventListener("close", () => {
      this.passphrase.value = "";
    });
    required("share-open-form", HTMLFormElement).addEventListener("submit", (event: Event) => {
      event.preventDefault();
      void this.submitOnce().catch(reportError);
    });
  }

  /** True while a package is being sealed or opened. */
  public get running(): boolean {
    return this.panel.running;
  }

  /** Seals `ids` into a package in a folder the user picks, then shows its passphrase once. */
  public async seal(ids: readonly NodeId[]): Promise<void> {
    if (ids.length === 0) return;
    const [destination]: string[] = await pickPaths("export");
    if (destination === undefined) return;
    const started: SealStarted = await startSeal(ids, destination);
    this.sealing = true;
    this.destination = destination;
    this.panel.follow(started.progress, fetchShareProgress);
    this.key.textContent = started.passphrase;
    this.keyDialog.showModal();
  }

  /** Lets the user pick a package, then asks for its passphrase. */
  public async open(): Promise<void> {
    const [path]: string[] = await pickPaths("package");
    if (path === undefined) return;
    this.packagePath = path;
    this.error.hidden = true;
    this.openDialog.showModal();
    this.passphrase.focus();
  }

  private async submit(): Promise<void> {
    this.error.hidden = true;
    this.submitButton.disabled = true;
    try {
      const folder: string = sharedFolderName(new Date());
      const started: ImportProgress = await openPackage(
        this.packagePath,
        this.passphrase.value,
        folder,
      );
      this.openDialog.close();
      this.sealing = false;
      this.panel.follow(started, fetchShareProgress);
    } catch (error: unknown) {
      this.error.textContent = errorMessage(error);
      this.error.hidden = false;
    } finally {
      this.submitButton.disabled = false;
    }
  }

  /** Hides a shown passphrase and the passphrase form, as locking does. */
  public dismiss(): void {
    this.keyDialog.close();
    this.openDialog.close();
  }
}
