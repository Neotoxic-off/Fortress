import {
  fetchCopyProgress,
  fetchSharedFolders,
  leaveSharedFolder,
  openOlderFolder,
  startCopy,
} from "./api.js";
import type { FolderControl, FolderSource } from "./contracts.js";
import { confirmLeaveFolder, confirmOlderCopy } from "./dialogs.js";
import { JoinFolderDialog, NewFolderDialog } from "./folderdialogs.js";
import { type Repeat, repeatInWindow } from "./idle.js";
import { ProgressPanel } from "./imports.js";
import {
  formatCount,
  type ImportSummary,
  type NodeId,
  progressRatio,
  visibleText,
} from "./model.js";
import type { PairingDialog } from "./pairing.js";
import { PeopleSheet } from "./people.js";
import type { ImportProgress, SharedFolder } from "./schema.js";
import { openFolder, type OpenFolder } from "./shared.js";
import type { Space } from "./space.js";
import { reportError, showToast } from "./toast.js";

const POLL_MILLISECONDS: number = 3000;
const GONE: string =
  "The files of this folder are gone from this device. Leave it, then ask for a new invitation.";

/** What the folders need from the page. */
export interface FolderHost {
  readonly pairing: PairingDialog;
  /** The list changed: a folder came, went, or something in its row did. */
  readonly onFolders: (folders: readonly SharedFolder[]) => void;
  /** Something arrived from someone else in this folder. */
  readonly onArrival: (folder: string) => Promise<void>;
  /** Lists the space on screen again. */
  readonly reload: () => Promise<void>;
  /** Shows a folder that was just made or joined. */
  readonly enter: (folder: string) => void;
  /** False while a reload would take away what the user is doing, such as typing a name. */
  readonly mayReload: () => boolean;
}

export function describeCopy(progress: ImportProgress): ImportSummary {
  const done: string = progress.doneFiles.toLocaleString("en-US");
  return {
    title: progress.running
      ? `Copying ${done} of ${formatCount(progress.totalFiles, "file")}…`
      : "Copy finished",
    detail: "Each file is encrypted again with the key of where it goes.",
    ratio: progressRatio(progress),
  };
}

/** What a poll of the folders found. */
export interface FolderNews {
  readonly folders: readonly SharedFolder[];
  readonly changed: boolean;
  /** The open folders where something arrived since `seen`. */
  readonly arrived: readonly string[];
}

/** Compares the list with the one before; `seen` counts the arrivals already shown. */
export function folderNews(
  before: readonly SharedFolder[],
  folders: readonly SharedFolder[],
  seen: ReadonlyMap<string, number>,
): FolderNews {
  const row = (folder: SharedFolder): unknown =>
    folder.state === "open" ? { ...folder, arrivals: 0 } : folder;
  return {
    folders,
    changed: JSON.stringify(before.map(row)) !== JSON.stringify(folders.map(row)),
    arrived: folders
      .filter(
        (folder: SharedFolder) =>
          folder.state === "open" && folder.arrivals !== (seen.get(folder.id) ?? 0),
      )
      .map((folder: SharedFolder) => folder.id),
  };
}

/** The shared folders of the open vault: follows them, and everything done to one as a whole. */
export class SharedFolders implements FolderControl {
  private readonly host: FolderHost;
  private readonly people: PeopleSheet;
  private readonly newFolder: NewFolderDialog = new NewFolderDialog();
  private readonly joinDialog: JoinFolderDialog;
  private readonly panel: ProgressPanel;
  private readonly repeat: Repeat;
  private folders: readonly SharedFolder[] = [];
  private seen: Map<string, number> = new Map<string, number>();
  private asking: Promise<void> | null = null;
  private stopPolling: (() => void) | null = null;

  public constructor(host: FolderHost, repeat: Repeat = repeatInWindow) {
    this.host = host;
    this.repeat = repeat;
    this.people = new PeopleSheet({
      pairing: host.pairing,
      onChange: (): void => {
        void this.refresh().catch(reportError);
      },
      leave: (folder: OpenFolder): void => {
        void this.leave(folder).catch(reportError);
      },
    });
    this.joinDialog = new JoinFolderDialog(() => {
      void this.welcome().catch(reportError);
    });
    this.panel = new ProgressPanel(
      "copy",
      {
        describe: describeCopy,
        done: (progress: ImportProgress): string =>
          `Copied ${formatCount(progress.doneFiles, "file")}.`,
        failedTitle: "Some items weren’t copied",
      },
      host.reload,
    );
  }

  /** True while items are copied, which a lock would cut short. */
  public get running(): boolean {
    return this.panel.running;
  }

  /** True while a folder is being joined. */
  public get isJoining(): boolean {
    return this.joinDialog.isJoining;
  }

  /** Called once the vault is open. Without a shared folder nothing is asked again. */
  public start(): void {
    if (this.stopPolling !== null) return;
    this.stopPolling = this.repeat(() => {
      if (this.folders.length > 0 && this.asking === null) void this.refresh().catch(reportError);
    }, POLL_MILLISECONDS);
    void this.refresh().catch(reportError);
  }

  public stop(): void {
    this.stopPolling?.();
    this.stopPolling = null;
    this.folders = [];
    this.seen = new Map<string, number>();
  }

  public create(source: FolderSource | null): void {
    this.newFolder.open(source?.name ?? "", (id: string) => {
      void this.show(id, source?.ids ?? []).catch(reportError);
    });
  }

  public join(): void {
    this.joinDialog.open();
  }

  public async showPeople(id: string): Promise<void> {
    const folder: OpenFolder | undefined = openFolder(this.folders, id);
    if (folder !== undefined) await this.people.open(folder);
  }

  public async resolve(folder: SharedFolder): Promise<void> {
    switch (folder.state) {
      case "open":
        return;
      case "missing":
        throw new Error(GONE);
      case "failed":
        throw new Error(folder.reason);
      case "older":
        if (!(await confirmOlderCopy(folder.reason, "This folder is older than expected"))) return;
        await openOlderFolder(folder.id);
        await this.refresh();
        this.host.enter(folder.id);
    }
  }

  public async leave(folder: SharedFolder): Promise<void> {
    if (!(await confirmLeaveFolder(`Leave “${visibleText(folder.name)}”?`))) return;
    await leaveSharedFolder(folder.id);
    await this.refresh();
    showToast(`You left “${visibleText(folder.name)}”.`);
  }

  public async copy(ids: readonly NodeId[], from: Space, to: Space): Promise<void> {
    if (ids.length === 0) return;
    this.panel.follow(await startCopy(ids, from, to), fetchCopyProgress);
  }

  /** Enters a folder just made, fills it, then shows who takes part. */
  private async show(id: string, ids: readonly NodeId[]): Promise<void> {
    await this.refresh();
    this.host.enter(id);
    await this.copy(ids, null, id);
    await this.showPeople(id);
  }

  private async welcome(): Promise<void> {
    const before: Set<string> = new Set(this.folders.map((folder: SharedFolder) => folder.id));
    await this.refresh();
    const joined: SharedFolder | undefined = this.folders.find(
      (folder: SharedFolder) => !before.has(folder.id),
    );
    if (joined !== undefined) this.host.enter(joined.id);
    showToast("You joined. The files arrive while Fortress is open on their device too.");
  }

  /** Asks once more when an answer is on its way: it may be older than what just changed. */
  private async refresh(): Promise<void> {
    // Whoever asked before is told when it fails.
    while (this.asking !== null) await this.asking.catch(() => undefined);
    this.asking = this.read().finally(() => {
      this.asking = null;
    });
    await this.asking;
  }

  private async read(): Promise<void> {
    const folders: SharedFolder[] = await fetchSharedFolders();
    // The vault was locked meanwhile.
    if (this.stopPolling === null) return;
    const news: FolderNews = folderNews(this.folders, folders, this.seen);
    this.folders = folders;
    if (news.changed) this.host.onFolders(folders);
    if (!this.host.mayReload()) return;
    for (const id of news.arrived) {
      await this.host.onArrival(id);
      this.seen.set(id, openFolder(folders, id)?.arrivals ?? 0);
    }
  }
}
