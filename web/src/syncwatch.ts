import type { Repeat } from "./idle.js";
import type { SyncStatus } from "./schema.js";

export const SYNC_POLL_MILLISECONDS: number = 3000;

/** What the watch needs, injected so tests run without a page. */
export interface SyncSources {
  readonly fetch: () => Promise<SyncStatus>;
  readonly onStatus: (status: SyncStatus) => void;
  /** Lists the vault again: changes or files arrived from another device. */
  readonly onArrival: () => Promise<void>;
  /** False while a reload would take away what the user is doing, such as typing a name. */
  readonly mayReload: () => boolean;
  readonly onError: (error: unknown) => void;
  readonly repeat: Repeat;
}

/** Follows the sync of the open vault, and shows what arrives from other devices. */
export class SyncWatch {
  private readonly sources: SyncSources;
  private shown: number = 0;
  private asking: boolean = false;
  private cancel: (() => void) | null = null;

  public constructor(sources: SyncSources) {
    this.sources = sources;
  }

  public start(): void {
    if (this.cancel !== null) return;
    this.shown = 0;
    this.cancel = this.sources.repeat(() => {
      void this.check().catch(this.sources.onError);
    }, SYNC_POLL_MILLISECONDS);
  }

  public stop(): void {
    this.cancel?.();
    this.cancel = null;
  }

  private async check(): Promise<void> {
    if (this.asking) return;
    this.asking = true;
    try {
      const status: SyncStatus = await this.sources.fetch();
      if (this.cancel === null) return;
      this.sources.onStatus(status);
      if (status.arrivals === this.shown || !this.sources.mayReload()) return;
      await this.sources.onArrival();
      this.shown = status.arrivals;
    } finally {
      this.asking = false;
    }
  }
}
