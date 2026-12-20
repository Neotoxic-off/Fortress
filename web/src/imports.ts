import { fetchImportProgress, startImport } from "./api.js";
import type { ImportControl } from "./contracts.js";
import { element, required } from "./dom.js";
import { describeImport, formatCount, type NodeId } from "./model.js";
import type { ImportFailure, ImportProgress } from "./schema.js";
import { reportError, showToast } from "./toast.js";

const POLL_MILLISECONDS = 600;
/** Reload the vault every few polls so imported items show up while the import runs. */
const POLLS_PER_REFRESH = 4;

/** The last part of a Windows or POSIX path: "b.jpg" for "C:\a\b.jpg". */
export function baseName(path: string): string {
  const parts = path.split(/[\\/]/).filter((part: string) => part !== "");
  return parts.at(-1) ?? path;
}

async function delay(milliseconds: number): Promise<void> {
  await new Promise<void>((resolve: () => void) => {
    window.setTimeout(resolve, milliseconds);
  });
}

function failureRow(failure: ImportFailure): HTMLLIElement {
  const name = element("span", "failure-name", baseName(failure.path));
  name.title = failure.path;
  const row = element("li", "failure");
  row.append(name, element("span", "failure-reason", failure.reason));
  return row;
}

export class ImportMonitor implements ImportControl {
  private readonly refresh: () => Promise<void>;
  private readonly panel: HTMLElement = required("import-panel", HTMLElement);
  private readonly title: HTMLElement = required("import-title", HTMLElement);
  private readonly detail: HTMLElement = required("import-detail", HTMLElement);
  private readonly meter: HTMLElement = required("import-meter", HTMLElement);
  private readonly current: HTMLElement = required("import-current", HTMLElement);
  private readonly failures: HTMLUListElement = required("import-failures", HTMLUListElement);
  private readonly dismiss: HTMLButtonElement = required("import-dismiss", HTMLButtonElement);
  private readonly overlay: HTMLElement = required("drop-overlay", HTMLElement);
  private readonly dropTitle: HTMLElement = required("drop-title", HTMLElement);
  private polling: boolean = false;

  public constructor(refresh: () => Promise<void>) {
    this.refresh = refresh;
    this.dismiss.addEventListener("click", () => {
      this.panel.hidden = true;
    });
  }

  public async start(parent: NodeId | null, paths: readonly string[]): Promise<void> {
    if (paths.length === 0) return;
    this.render(await startImport(parent, paths));
    if (!this.polling) void this.follow().catch(reportError);
  }

  /** True while an import is being followed to its end. */
  public get running(): boolean {
    return this.polling;
  }

  public setDragging(active: boolean, targetName: string): void {
    this.overlay.hidden = !active;
    if (active) this.dropTitle.textContent = `Drop to encrypt into “${targetName}”`;
  }

  private async follow(): Promise<void> {
    this.polling = true;
    try {
      await this.poll();
    } finally {
      this.polling = false;
    }
  }

  private async poll(): Promise<void> {
    let polls = 0;
    let progress: ImportProgress;
    do {
      await delay(POLL_MILLISECONDS);
      progress = await fetchImportProgress();
      this.render(progress);
      polls += 1;
      if (polls % POLLS_PER_REFRESH === 0) await this.refresh();
    } while (progress.running);
    await this.refresh();
    this.finish(progress);
  }

  private render(progress: ImportProgress): void {
    const summary = describeImport(progress);
    this.panel.hidden = false;
    this.dismiss.hidden = true;
    this.failures.hidden = true;
    this.failures.replaceChildren();
    this.title.textContent = summary.title;
    this.detail.textContent = summary.detail;
    this.meter.style.setProperty("--ratio", String(summary.ratio));
    this.current.textContent = progress.current === null ? "" : baseName(progress.current);
  }

  private finish(progress: ImportProgress): void {
    if (progress.failures.length === 0) {
      this.panel.hidden = true;
      showToast(`Encrypted ${formatCount(progress.doneFiles, "item")} into your vault.`);
      return;
    }
    this.title.textContent = "Some items weren’t imported";
    this.detail.textContent = "Each item below says what happened to it.";
    this.current.textContent = "";
    this.failures.replaceChildren(...progress.failures.map(failureRow));
    this.failures.hidden = false;
    this.dismiss.hidden = false;
  }
}
