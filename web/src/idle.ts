/** The vault locks after this long without input, playing media or a running import. */
export const IDLE_LIMIT_MILLISECONDS = 5 * 60 * 1000;

/** Compares wall-clock times, so a check after sleep or hibernation locks at once. */
export const CHECK_MILLISECONDS = 10_000;
const ACTIVITY_EVENTS = ["pointerdown", "pointermove", "keydown", "wheel", "touchstart"] as const;

export interface IdleCheck {
  /** Milliseconds since the Unix epoch, as `Date.now()` gives them. */
  readonly now: number;
  readonly lastActivity: number;
  readonly mediaPlaying: boolean;
  /** Locking would make a running import fail. */
  readonly importRunning: boolean;
}

export function shouldLock(check: IdleCheck): boolean {
  if (check.mediaPlaying || check.importRunning) return false;
  return check.now - check.lastActivity >= IDLE_LIMIT_MILLISECONDS;
}

/** Calls `tick` every `milliseconds` until the returned function is called. */
export type Repeat = (tick: () => void, milliseconds: number) => () => void;

export interface IdleSources {
  readonly onIdle: () => Promise<void>;
  readonly onError: (error: unknown) => void;
  readonly importRunning: () => boolean;
  readonly mediaPlaying: () => boolean;
  readonly now: () => number;
  readonly repeat: Repeat;
}

export const repeatInWindow: Repeat = (tick: () => void, milliseconds: number): (() => void) => {
  const timer = window.setInterval(tick, milliseconds);
  return (): void => {
    window.clearInterval(timer);
  };
};

export function documentMediaPlaying(): boolean {
  const players = [
    ...document.getElementsByTagName("video"),
    ...document.getElementsByTagName("audio"),
  ];
  return players.some((media: HTMLMediaElement) => !media.paused && !media.ended);
}

/** Calls `onIdle` once the vault has been left alone for the limit; runs between start and stop. */
export class IdleLock {
  private readonly sources: IdleSources;
  private lastActivity: number;
  private cancel: (() => void) | null = null;

  public constructor(sources: IdleSources) {
    this.sources = sources;
    this.lastActivity = sources.now();
  }

  public install(): void {
    for (const type of ACTIVITY_EVENTS) {
      window.addEventListener(
        type,
        () => {
          this.recordActivity();
        },
        { capture: true, passive: true },
      );
    }
  }

  public start(): void {
    this.lastActivity = this.sources.now();
    this.cancel ??= this.sources.repeat(() => {
      this.check();
    }, CHECK_MILLISECONDS);
  }

  public stop(): void {
    this.cancel?.();
    this.cancel = null;
  }

  public recordActivity(): void {
    // The input that wakes the computer must not hide that the limit passed while it slept.
    if (this.cancel !== null) this.check();
    this.lastActivity = this.sources.now();
  }

  private check(): void {
    const check: IdleCheck = {
      now: this.sources.now(),
      lastActivity: this.lastActivity,
      mediaPlaying: this.sources.mediaPlaying(),
      importRunning: this.sources.importRunning(),
    };
    if (shouldLock(check)) {
      this.lock();
      return;
    }
    // Media and imports count as activity, so the limit starts over once they end.
    if (check.mediaPlaying || check.importRunning) this.lastActivity = check.now;
  }

  private lock(): void {
    this.stop();
    this.sources.onIdle().catch((error: unknown) => {
      // A refused or failed lock must not leave the vault open with no timer to retry.
      this.start();
      this.sources.onError(error);
    });
  }
}
