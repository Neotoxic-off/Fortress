import {
  fetchBackupProgress,
  fetchCheckProgress,
  pickPaths,
  startBackup,
  startCheck,
} from "./api.js";
import { required } from "./dom.js";
import { type PanelCopy, ProgressPanel } from "./imports.js";
import { formatCount, type ImportSummary, progressRatio } from "./model.js";
import type { ImportProgress } from "./schema.js";
import { reportError } from "./toast.js";

/** "Checking 12 of 40 files…" while running. */
export function describeCheck(progress: ImportProgress): ImportSummary {
  const done = progress.doneFiles.toLocaleString("en-US");
  const title = progress.running
    ? `Checking ${done} of ${formatCount(progress.totalFiles, "file")}…`
    : "Check finished";
  return {
    title,
    detail: "Each file is decrypted to find damage. Nothing is changed.",
    ratio: progressRatio(progress),
  };
}

/** "Backing up 12 of 40 files…" while running. */
export function describeBackup(progress: ImportProgress): ImportSummary {
  const done = progress.doneFiles.toLocaleString("en-US");
  const title = progress.running
    ? `Backing up ${done} of ${formatCount(progress.totalFiles, "file")}…`
    : "Backup finished";
  return {
    title,
    detail: "Encrypted copies. Only what changed is copied.",
    ratio: progressRatio(progress),
  };
}

export function checkedMessage(files: number): string {
  return `Checked ${formatCount(files, "file")}. Nothing is damaged or missing.`;
}

export function backedUpMessage(files: number): string {
  return `Backed up ${formatCount(files, "file")}. The copy opens with your password.`;
}

const CHECK_COPY: PanelCopy = {
  describe: describeCheck,
  done: (progress: ImportProgress): string => checkedMessage(progress.totalFiles),
  failedTitle: "Some files are damaged or missing",
};

const BACKUP_COPY: PanelCopy = {
  describe: describeBackup,
  done: (progress: ImportProgress): string => backedUpMessage(progress.totalFiles),
  failedTitle: "The backup is not complete",
};

const noRefresh = (): Promise<void> => Promise.resolve();

/** The Vault group of Settings: Check Vault and Back Up Vault, each followed in its own panel. */
export class VaultCare {
  private readonly settings: HTMLDialogElement = required("settings-dialog", HTMLDialogElement);
  private readonly checkPanel: ProgressPanel = new ProgressPanel("check", CHECK_COPY, noRefresh);
  private readonly backupPanel: ProgressPanel = new ProgressPanel("backup", BACKUP_COPY, noRefresh);

  public constructor() {
    required("check-vault-button", HTMLButtonElement).addEventListener("click", () => {
      void this.check().catch(reportError);
    });
    required("backup-vault-button", HTMLButtonElement).addEventListener("click", () => {
      void this.backUp().catch(reportError);
    });
  }

  /** True while a check or a backup is being followed to its end. */
  public get running(): boolean {
    return this.checkPanel.running || this.backupPanel.running;
  }

  private async check(): Promise<void> {
    const started = await startCheck();
    this.settings.close();
    this.checkPanel.follow(started, fetchCheckProgress);
  }

  private async backUp(): Promise<void> {
    const [destination] = await pickPaths("backup");
    if (destination === undefined) return;
    const started = await startBackup(destination);
    this.settings.close();
    this.backupPanel.follow(started, fetchBackupProgress);
  }
}
