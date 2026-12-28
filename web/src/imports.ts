import {
  answerDuplicates,
  cancelExport,
  cancelImport,
  fetchExportProgress,
  fetchImportProgress,
  startExport,
  startImport,
  startVersion,
} from "./api.js";
import type { ExportControl, ImportControl } from "./contracts.js";
import { confirmFirstImport, confirmImportDuplicates, dismissImportDuplicates } from "./dialogs.js";
import { element, nameElement, nameNodes, required, showProgress } from "./dom.js";
import { repeatInWindow } from "./idle.js";
import {
  describeExport,
  describeImport,
  formatCount,
  type ImportSummary,
  type NodeId,
  visibleText,
} from "./model.js";
import { isInOneDrive, ONEDRIVE_IMPORT_WARNING } from "./onedrive.js";
import { keepAwake, onPhone, tellApp } from "./phone.js";
import { preferences, updatePreferences } from "./preferences.js";
import { offerRecentCleanup } from "./recent.js";
import { RemainingTime, remainingText } from "./remaining.js";
import type { ImportFailure, ImportProgress } from "./schema.js";
import type { Space } from "./space.js";
import { reportError, showNotice, showToast } from "./toast.js";

const POLL_MILLISECONDS: number = 600;
/** Reload the vault every few polls so imported items show up while the import runs. */
const POLLS_PER_REFRESH: number = 4;

/** What a progress panel says about its kind of job. */
export interface PanelCopy {
  readonly describe: (progress: ImportProgress) => ImportSummary;
  /** The toast once every item went through. */
  readonly done: (progress: ImportProgress) => string;
  readonly failedTitle: string;
  /** Runs once the job has ended, with or without failures. */
  readonly finished?: (progress: ImportProgress) => void;
  /** Asks the server to stop the job; absent when the panel has no Cancel button. */
  readonly cancel?: () => Promise<ImportProgress>;
  /**
   * Runs after each poll, which waits for it: the job may be waiting for the user's answer. It
   * does not count as running meanwhile, so the idle lock can still end it.
   */
  readonly review?: (progress: ImportProgress) => Promise<void>;
}

/** What the Cancel button of a running job shows. */
export interface CancelState {
  readonly hidden: boolean;
  readonly disabled: boolean;
}

const IMPORT_COPY: PanelCopy = {
  describe: describeImport,
  done: importedMessage,
  failedTitle: "Some items need a look",
  cancel: cancelImport,
  review: reviewDuplicates,
};

const EXPORT_COPY: PanelCopy = {
  describe: describeExport,
  done: (progress: ImportProgress): string => exportedMessage(progress.doneFiles),
  failedTitle: "Some items weren’t exported as asked",
  cancel: cancelExport,
};

/** The last part of a Windows or POSIX path: "b.jpg" for "C:\a\b.jpg". */
export function baseName(path: string): string {
  const parts: string[] = path.split(/[\\/]/).filter((part: string) => part !== "");
  return parts.at(-1) ?? path;
}

/** What became of the originals: erased once in Fortress, kept when skipped as already there. */
export function importedMessage(progress: ImportProgress, phone: boolean = false): string {
  const imported: number = progress.doneFiles - progress.skipped;
  const erased: string = imported === 1 ? "The original was erased." : "The originals were erased.";
  const stored: string =
    imported === 1
      ? "1 item is now in Fortress."
      : `${formatCount(imported, "item")} are now in Fortress.`;
  // On a phone the app asks about the originals next.
  const moved: string = phone ? stored : `${stored} ${erased}`;
  const skipped: string = `${formatCount(progress.skipped, "file")} already in the vault, skipped.`;
  if (imported === 0) return progress.skipped === 0 ? "Nothing was imported." : skipped;
  return progress.skipped === 0 ? moved : `${moved} ${skipped}`;
}

/** The same for an import into a shared folder, which leaves the originals alone. */
export function sharedImportMessage(progress: ImportProgress): string {
  const imported: number = progress.doneFiles - progress.skipped;
  if (imported === 0) return "Nothing was imported.";
  const added: string =
    imported === 1 ? "1 item was added." : `${formatCount(imported, "item")} were added.`;
  return `${added} Originals put in a shared folder stay on this device, unencrypted.`;
}

/**
 * Before the first import ever, says what an import does to the originals; true to go on. Going
 * on is remembered, so the sheet shows once.
 */
export async function agreeToFirstImport(
  explained: boolean,
  ask: () => Promise<boolean>,
  remember: () => Promise<void>,
): Promise<boolean> {
  if (explained) return true;
  if (!(await ask())) return false;
  await remember();
  return true;
}

/** The first-import sheet as the app shows it, remembered in the preferences. */
export async function firstImportAgreed(): Promise<boolean> {
  return agreeToFirstImport(preferences().importExplained, confirmFirstImport, () =>
    updatePreferences({ importExplained: true }),
  );
}

export function exportedMessage(files: number): string {
  return `Exported ${formatCount(files, "file")}.`;
}

/** The button shows while the job runs and is disabled once the job was asked to stop. */
export function cancelState(progress: ImportProgress): CancelState {
  return { hidden: !progress.running, disabled: progress.cancelled };
}

/**
 * A Cancel reply shows only while the panel still follows a running job: a reply that comes
 * back after the job ended would reopen the finished panel with no way to dismiss it.
 */
export function showsCancelReply(following: boolean, reply: ImportProgress): boolean {
  return following && reply.running;
}

/** The question while the import waits for "Skip them?"; null when it asks nothing. */
export function duplicatesQuestion(progress: ImportProgress): string | null {
  if (progress.duplicates === 0) return null;
  return progress.duplicates === 1
    ? "1 of these files is already in the vault."
    : `${String(progress.duplicates)} of these files are already in the vault.`;
}

/**
 * Asks "Skip them?" when the import waits for it, then sends the answer. The question closes
 * unanswered when the server stops asking (it timed out) or the vault locks.
 */
async function reviewDuplicates(progress: ImportProgress): Promise<void> {
  const question: string | null = duplicatesQuestion(progress);
  if (question === null) return;
  const stopWatching: () => void = repeatInWindow((): void => {
    void closeUnaskedQuestion().catch(reportError);
  }, POLL_MILLISECONDS);
  try {
    const importAnyway: boolean | null = await confirmImportDuplicates(question);
    if (importAnyway !== null) await answerDuplicates(importAnyway).catch(reportError);
  } finally {
    stopWatching();
  }
}

async function closeUnaskedQuestion(): Promise<void> {
  const progress: ImportProgress = await fetchImportProgress();
  if (progress.duplicates === 0) dismissImportDuplicates();
}

/**
 * Asks the server to stop the job a panel follows, then waits until it has ended: what it already
 * did stays. A job the panel does not follow is left alone.
 */
export async function stopJob(
  following: boolean,
  cancel: () => Promise<unknown>,
  ended: Promise<void>,
): Promise<void> {
  if (!following) return;
  await cancel();
  await ended;
}

/** The toast once every item went through: "Import cancelled. Encrypted 3 items…" after a cancel. */
export function finishedMessage(copy: PanelCopy, progress: ImportProgress): string {
  const done: string = copy.done(progress);
  return progress.cancelled ? `${copy.describe(progress).title}. ${done}` : done;
}

/** The time left comes first: it is what people look for. */
export function detailWithTime(detail: string, left: string): string {
  return left === "" ? detail : `${left} · ${detail}`;
}

async function delay(milliseconds: number): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    window.setTimeout(resolve, milliseconds);
  });
}

function failureRow(failure: ImportFailure): HTMLLIElement {
  const name: HTMLSpanElement = nameElement("span", "failure-name", baseName(failure.path));
  name.title = visibleText(failure.path);
  const row: HTMLLIElement = element("li", "failure");
  row.append(name, element("span", "failure-reason", failure.reason));
  return row;
}

/** The floating card of one kind of background job (`<prefix>-panel` in index.html). */
export class ProgressPanel {
  private readonly copy: PanelCopy;
  private readonly refresh: () => Promise<void>;
  private readonly panel: HTMLElement;
  private readonly title: HTMLElement;
  private readonly detail: HTMLElement;
  private readonly meter: HTMLElement;
  private readonly current: HTMLElement;
  private readonly failures: HTMLUListElement;
  private readonly dismiss: HTMLButtonElement;
  private readonly cancelButton: HTMLButtonElement | null;
  private readonly remaining: RemainingTime = new RemainingTime();
  private polling: boolean = false;
  /** Settles once the followed job has ended. */
  private ended: Promise<void> = Promise.resolve();
  /** The job waits for the user's answer. */
  private reviewing: boolean = false;

  public constructor(prefix: string, copy: PanelCopy, refresh: () => Promise<void>) {
    this.copy = copy;
    this.refresh = refresh;
    this.panel = required(`${prefix}-panel`, HTMLElement);
    this.title = required(`${prefix}-title`, HTMLElement);
    this.detail = required(`${prefix}-detail`, HTMLElement);
    this.meter = required(`${prefix}-meter`, HTMLElement);
    this.current = required(`${prefix}-current`, HTMLElement);
    this.failures = required(`${prefix}-failures`, HTMLUListElement);
    this.dismiss = required(`${prefix}-dismiss`, HTMLButtonElement);
    this.dismiss.addEventListener("click", () => {
      this.panel.hidden = true;
    });
    this.cancelButton = copy.cancel === undefined ? null : this.bindCancel(prefix, copy.cancel);
  }

  private bindCancel(prefix: string, request: () => Promise<ImportProgress>): HTMLButtonElement {
    const button: HTMLButtonElement = required(`${prefix}-cancel`, HTMLButtonElement);
    button.addEventListener("click", () => {
      button.disabled = true;
      void request()
        .then((progress: ImportProgress) => {
          if (showsCancelReply(this.polling, progress)) this.render(progress);
        })
        .catch(reportError);
    });
    return button;
  }

  /** True while a job is being followed to its end, except while it waits for an answer. */
  public get running(): boolean {
    return this.polling && !this.reviewing;
  }

  /** Shows the job just started, then follows it unless that is already happening. */
  public follow(started: ImportProgress, fetchProgress: () => Promise<ImportProgress>): void {
    this.render(started);
    if (!this.polling) this.ended = this.track(fetchProgress).catch(reportError);
  }

  /** Cancels the job being followed and waits for its end; nothing happens when none runs. */
  public async stop(): Promise<void> {
    if (this.copy.cancel === undefined) return;
    await stopJob(this.running, this.copy.cancel, this.ended);
  }

  private async track(fetchProgress: () => Promise<ImportProgress>): Promise<void> {
    this.polling = true;
    keepAwake(this.panel.id, true);
    try {
      await this.poll(fetchProgress);
    } finally {
      this.polling = false;
      keepAwake(this.panel.id, false);
    }
  }

  private async poll(fetchProgress: () => Promise<ImportProgress>): Promise<void> {
    let polls: number = 0;
    let progress: ImportProgress;
    do {
      await delay(POLL_MILLISECONDS);
      progress = await fetchProgress();
      this.render(progress);
      await this.review(progress);
      polls += 1;
      if (polls % POLLS_PER_REFRESH === 0) await this.refresh();
    } while (progress.running);
    await this.refresh();
    this.finish(progress);
  }

  private async review(progress: ImportProgress): Promise<void> {
    if (this.copy.review === undefined) return;
    this.reviewing = true;
    try {
      await this.copy.review(progress);
    } finally {
      this.reviewing = false;
    }
  }

  /** Empty while there is no telling, and once the job is stopping. */
  private timeLeft(progress: ImportProgress): string {
    if (!progress.running || progress.cancelled) return "";
    const { doneBytes, totalBytes }: ImportProgress = progress;
    return remainingText(this.remaining.record(Date.now(), doneBytes, totalBytes));
  }

  private render(progress: ImportProgress): void {
    const summary: ImportSummary = this.copy.describe(progress);
    this.panel.hidden = false;
    this.dismiss.hidden = true;
    this.failures.hidden = true;
    this.failures.replaceChildren();
    this.title.textContent = summary.title;
    this.detail.textContent = detailWithTime(summary.detail, this.timeLeft(progress));
    showProgress(this.meter, summary.ratio);
    this.current.replaceChildren(
      ...nameNodes(progress.current === null ? "" : baseName(progress.current)),
    );
    if (this.cancelButton !== null) Object.assign(this.cancelButton, cancelState(progress));
  }

  private finish(progress: ImportProgress): void {
    this.copy.finished?.(progress);
    if (progress.failures.length === 0) {
      this.panel.hidden = true;
      showToast(finishedMessage(this.copy, progress));
      return;
    }
    this.title.textContent = this.copy.failedTitle;
    this.detail.textContent = "Each item below says what happened to it.";
    this.current.textContent = "";
    this.failures.replaceChildren(...progress.failures.map(failureRow));
    this.failures.hidden = false;
    this.dismiss.hidden = false;
  }
}

export class ImportMonitor implements ImportControl {
  private readonly panel: ProgressPanel;
  private readonly overlay: HTMLElement = required("drop-overlay", HTMLElement);
  private readonly dropTitle: HTMLElement = required("drop-title", HTMLElement);
  private oneDriveFolders: readonly string[] = [];
  /** True once an import from OneDrive started; the notice shows when the run ends. */
  private fromOneDrive: boolean = false;
  /** True when the run puts files into a shared folder. */
  private intoShared: boolean = false;
  /** What the run was given. */
  private readonly picked: string[] = [];

  public constructor(refresh: () => Promise<void>) {
    const copy: PanelCopy = {
      ...IMPORT_COPY,
      done: (progress: ImportProgress): string =>
        this.intoShared ? sharedImportMessage(progress) : importedMessage(progress, onPhone()),
      finished: (): void => {
        this.releasePicked(this.picked.splice(0));
        this.warnAboutOneDrive();
        void offerRecentCleanup().catch(reportError);
      },
    };
    this.panel = new ProgressPanel("import", copy, refresh);
  }

  public setOneDriveFolders(folders: readonly string[]): void {
    this.oneDriveFolders = folders;
  }

  public async start(space: Space, parent: NodeId | null, paths: readonly string[]): Promise<void> {
    if (paths.length === 0) return;
    await this.launch(space, paths, () => startImport(space, parent, paths));
  }

  public async replace(space: Space, old: NodeId, path: string): Promise<void> {
    await this.launch(space, [path], () => startVersion(space, old, path));
  }

  private async launch(
    space: Space,
    paths: readonly string[],
    request: () => Promise<ImportProgress>,
  ): Promise<void> {
    if (space === null && !(await firstImportAgreed())) {
      this.releasePicked(paths);
      return;
    }
    try {
      const started: ImportProgress = await request();
      this.picked.push(...paths);
      if (space === null) this.follow(started, paths);
      else this.show(started, true);
    } catch (error: unknown) {
      this.releasePicked(paths);
      throw error;
    }
  }

  /** The app holds copies of the files picked on a phone, and offers to delete the originals. */
  private releasePicked(paths: readonly string[]): void {
    tellApp("picked", JSON.stringify(paths));
  }

  /** Shows the import of `paths` the server just started. */
  public follow(started: ImportProgress, paths: readonly string[]): void {
    if (paths.some((path: string) => isInOneDrive(path, this.oneDriveFolders)))
      this.fromOneDrive = true;
    this.show(started, false);
  }

  private show(started: ImportProgress, intoShared: boolean): void {
    // One that joins a run under way ends with it, and is told of with it.
    this.intoShared = intoShared || (this.panel.running && this.intoShared);
    this.panel.follow(started, fetchImportProgress);
  }

  private warnAboutOneDrive(): void {
    if (!this.fromOneDrive) return;
    this.fromOneDrive = false;
    showNotice("onedrive-import", ONEDRIVE_IMPORT_WARNING);
  }

  /** True while an import is being followed to its end. */
  public get running(): boolean {
    return this.panel.running;
  }

  public stop(): Promise<void> {
    return this.panel.stop();
  }

  public setDragging(active: boolean, targetName: string): void {
    this.overlay.hidden = !active;
    if (active) this.dropTitle.textContent = `Drop to encrypt into “${visibleText(targetName)}”`;
  }
}

export class ExportMonitor implements ExportControl {
  private destination: string = "";
  private readonly panel: ProgressPanel = new ProgressPanel(
    "export",
    {
      ...EXPORT_COPY,
      finished: (): void => {
        tellApp("exported", this.destination);
      },
    },
    () => Promise.resolve(),
  );

  public async start(
    space: Space,
    ids: readonly NodeId[],
    destination: string,
    cleanPhotos: boolean,
  ): Promise<void> {
    if (ids.length === 0) return;
    const started: ImportProgress = await startExport(space, ids, destination, cleanPhotos);
    this.destination = destination;
    this.panel.follow(started, fetchExportProgress);
  }

  /** True while an export is being followed to its end. */
  public get running(): boolean {
    return this.panel.running;
  }

  public stop(): Promise<void> {
    return this.panel.stop();
  }
}
