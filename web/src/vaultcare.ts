import {
  fetchBackupProgress,
  fetchCheckProgress,
  fetchRepairProgress,
  fetchStatus,
  pickPaths,
  startBackup,
  startCheck,
  startRepair,
  upgradeVault,
} from "./api.js";
import { required } from "./dom.js";
import { type PanelCopy, ProgressPanel } from "./imports.js";
import { formatCount, type ImportSummary, progressRatio } from "./model.js";
import { leavePane } from "./panes.js";
import type { ImportProgress, Status } from "./schema.js";
import { reportError, showToast } from "./toast.js";
import {
  askUpgrade,
  installUpgradeDialog,
  type UpgradeChoice,
  type UpgradeRow,
  UPGRADED_MESSAGE,
  UPGRADED_NOTE,
  upgradeRow,
} from "./upgrade.js";

const DAY_SECONDS: number = 86_400;
const MILLISECONDS_PER_SECOND: number = 1000;
/** Past this many days since the last backup, the sidebar reminds the user to back up. */
export const BACKUP_REMINDER_DAYS: number = 14;

/** Shown once a re-key finished: backups made before still open with the old secrets. */
export const REKEYED_ADVICE: string =
  "The vault has a new key. Back it up into a new, empty folder and check that backup. Then delete the old backup folder yourself: it still opens with your old password and recovery key.";

/** Shown once a re-key finished; `problems` counts what it could not re-encrypt. */
export function rekeyedAdvice(problems: number): string {
  return problems === 0
    ? REKEYED_ADVICE
    : "The vault has a new key, but some files were damaged before: the Re-key panel lists them. Keep your older backups until you got those files back: they still open with your old password and recovery key.";
}

/** Shown once the password changed: backups made before still hold the old one. */
export const PASSWORD_CHANGED_ADVICE: string =
  "Back up the vault again: backups made before still open with your old password. Re-key Vault in Settings makes them stop opening this vault's files.";

/** Seconds since 1970, as the server counts them. */
export function nowInSeconds(): number {
  return Date.now() / MILLISECONDS_PER_SECOND;
}

function daysSince(lastBackup: number, now: number): number {
  return Math.max(0, Math.floor((now - lastBackup) / DAY_SECONDS));
}

/** "Last backup: 12 days ago", "Last backup: today" or "Never backed up"; times in seconds. */
export function lastBackupLabel(lastBackup: number | null, now: number): string {
  if (lastBackup === null) return "Never backed up";
  const days: number = daysSince(lastBackup, now);
  if (days === 0) return "Last backup: today";
  if (days === 1) return "Last backup: yesterday";
  return `Last backup: ${formatCount(days, "day")} ago`;
}

/** True when a vault holding files was never backed up, or not for over 14 days. */
export function backupDue(status: Pick<Status, "lastBackup" | "holdsFiles">, now: number): boolean {
  if (!status.holdsFiles) return false;
  return status.lastBackup === null || daysSince(status.lastBackup, now) > BACKUP_REMINDER_DAYS;
}

/** "Re-encrypting 12 of 40 files…" while running. */
export function describeRekey(progress: ImportProgress): ImportSummary {
  const done: string = progress.doneFiles.toLocaleString("en-US");
  const title: string = progress.running
    ? `Re-encrypting ${done} of ${formatCount(progress.totalFiles, "file")}…`
    : "Re-key finished";
  return {
    title,
    detail: "Keep your current recovery key until the re-key finishes.",
    ratio: progressRatio(progress),
  };
}

export function rekeyedMessage(files: number): string {
  return `Re-encrypted ${formatCount(files, "file")} with the new key.`;
}

/** "Checking 12 of 40 files…" while running. */
export function describeCheck(progress: ImportProgress): ImportSummary {
  const done: string = progress.doneFiles.toLocaleString("en-US");
  const title: string = progress.running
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
  const done: string = progress.doneFiles.toLocaleString("en-US");
  const title: string = progress.running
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

/** "Repairing: 12 of 40 files checked…" while running. */
export function describeRepair(progress: ImportProgress): ImportSummary {
  const done: string = progress.doneFiles.toLocaleString("en-US");
  const title: string = progress.running
    ? `Repairing: ${done} of ${formatCount(progress.totalFiles, "file")} checked…`
    : "Repair finished";
  return {
    title,
    detail: "Only damaged or missing files are replaced. The backup is not changed.",
    ratio: progressRatio(progress),
  };
}

export function repairedMessage(progress: ImportProgress): string {
  return progress.repaired === 0
    ? checkedMessage(progress.totalFiles)
    : `Repaired ${formatCount(progress.repaired, "file")} from the backup.`;
}

const REPAIR_COPY: PanelCopy = {
  describe: describeRepair,
  done: repairedMessage,
  failedTitle: "Some files could not be repaired",
  finished: (progress: ImportProgress): void => {
    // The panel then lists only what failed.
    if (progress.failures.length > 0 && progress.repaired > 0) showToast(repairedMessage(progress));
  },
};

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

/** The Upgrade Vault row. */
function showFormat(status: Status): void {
  const row: UpgradeRow = upgradeRow(status);
  required("upgrade-row", HTMLElement).hidden = row === "hidden";
  required("upgrade-vault-button", HTMLButtonElement).hidden = row !== "offered";
  required("upgrade-status", HTMLElement).textContent = row === "upgraded" ? UPGRADED_NOTE : "";
}

/**
 * The Vault section of Settings: Check Vault, Back Up Vault and Repair from Backup, each followed in
 * its own panel, and when the last backup was, with a reminder in the sidebar once one is due.
 */
export class VaultCare {
  private readonly checkPanel: ProgressPanel = new ProgressPanel("check", CHECK_COPY, noRefresh);
  private readonly repairPanel: ProgressPanel = new ProgressPanel("repair", REPAIR_COPY, noRefresh);
  private readonly backupPanel: ProgressPanel;
  private readonly backUpNow: HTMLButtonElement = required("backup-now-button", HTMLButtonElement);
  /** Where the last backup went; the next one goes there unless the user picks another folder. */
  private backupFolder: string | null = null;
  /** The backup under way was asked for by the Upgrade Vault question. */
  private upgradeNext: boolean = false;
  private readonly reminder: HTMLElement = required("backup-reminder", HTMLElement);

  public constructor() {
    this.backupPanel = new ProgressPanel(
      "backup",
      {
        ...BACKUP_COPY,
        finished: (progress: ImportProgress): void => {
          void this.refreshBackupAge().catch(reportError);
          this.goOnUpgrading(progress);
        },
      },
      noRefresh,
    );
    required("backup-vault-button", HTMLButtonElement).addEventListener("click", () => {
      void this.backUpElsewhere().catch(reportError);
    });
    this.backUpNow.addEventListener("click", () => {
      void this.backUp(null).catch(reportError);
    });
    required("backup-reminder-button", HTMLButtonElement).addEventListener("click", () => {
      const started: Promise<void> =
        this.backupFolder === null ? this.backUpElsewhere() : this.backUp(null);
      void started.catch(reportError);
    });
    required("repair-vault-button", HTMLButtonElement).addEventListener("click", () => {
      void this.repair().catch(reportError);
    });
    required("check-vault-button", HTMLButtonElement).addEventListener("click", () => {
      void this.check().catch(reportError);
    });
    required("settings-button", HTMLButtonElement).addEventListener("click", () => {
      void this.refreshBackupAge().catch(reportError);
    });
    installUpgradeDialog();
    required("upgrade-vault-button", HTMLButtonElement).addEventListener("click", () => {
      void this.upgrade().catch(reportError);
    });
  }

  /** Says when the vault was last backed up, in Settings and, once one is due, in the sidebar. */
  public showBackupAge(status: Status): void {
    const label: string = lastBackupLabel(status.lastBackup, nowInSeconds());
    const folder: string | null = status.backupFolder;
    this.backupFolder = folder;
    required("last-backup", HTMLElement).textContent =
      folder === null ? label : `${label}, to ${folder}`;
    this.backUpNow.hidden = folder === null;
    required("backup-vault-button", HTMLButtonElement).textContent =
      folder === null ? "Back Up Vault…" : "Back Up Elsewhere…";
    required("backup-reminder-button", HTMLButtonElement).textContent =
      folder === null ? "Back Up…" : "Back Up Now";
    required("backup-reminder-text", HTMLElement).textContent = `${label}.`;
    this.reminder.hidden = !backupDue(status, nowInSeconds());
    showFormat(status);
  }

  private async refreshBackupAge(): Promise<void> {
    this.showBackupAge(await fetchStatus());
  }

  /** Asks again whether to upgrade once the backup it waited for is whole. */
  private goOnUpgrading(progress: ImportProgress): void {
    const wanted: boolean = this.upgradeNext;
    this.upgradeNext = false;
    if (!wanted || progress.cancelled || progress.failures.length > 0) return;
    void this.upgrade().catch(reportError);
  }

  /** Back Up First runs the usual backup, then asks again. */
  private async upgrade(): Promise<void> {
    const choice: UpgradeChoice = await askUpgrade();
    if (choice === "backup") {
      await (this.backupFolder === null ? this.backUpElsewhere() : this.backUp(null));
      this.upgradeNext = this.backupPanel.running;
      return;
    }
    if (choice !== "upgrade") return;
    await upgradeVault();
    showToast(UPGRADED_MESSAGE);
    await this.refreshBackupAge();
  }

  /** True while a check, a backup or a repair is being followed to its end. */
  public get running(): boolean {
    return this.checkPanel.running || this.backupPanel.running || this.repairPanel.running;
  }

  private async check(): Promise<void> {
    const started: ImportProgress = await startCheck();
    leavePane("settings");
    this.checkPanel.follow(started, fetchCheckProgress);
  }

  private async repair(): Promise<void> {
    const [source]: string[] = await pickPaths("repair");
    if (source === undefined) return;
    const started: ImportProgress = await startRepair(source);
    leavePane("settings");
    this.repairPanel.follow(started, fetchRepairProgress);
  }

  private async backUpElsewhere(): Promise<void> {
    const [destination]: string[] = await pickPaths("backup");
    if (destination !== undefined) await this.backUp(destination);
  }

  private async backUp(destination: string | null): Promise<void> {
    this.upgradeNext = false;
    const started: ImportProgress = await startBackup(destination);
    leavePane("settings");
    this.backupPanel.follow(started, fetchBackupProgress);
  }
}
