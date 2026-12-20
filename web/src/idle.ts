/** The auto-lock delays Settings offers, in minutes (src/config.rs holds the same list). */
export const AUTO_LOCK_MINUTES = [1, 5, 15, 30] as const;
export type AutoLockMinutes = (typeof AUTO_LOCK_MINUTES)[number];
export const DEFAULT_AUTO_LOCK_MINUTES: AutoLockMinutes = 5;
export const MINUTE_MILLISECONDS = 60_000;

/** Compares wall-clock times, so a check after sleep or hibernation locks at once. */
export const CHECK_MILLISECONDS = 10_000;
/** How much later than planned a check may run before it means the computer slept. */
export const CLOCK_JUMP_MILLISECONDS = 30_000;
/** Activity tells the server the window is alive at most this often (src/server.rs). */
export const HEARTBEAT_MILLISECONDS = 30_000;
const ACTIVITY_EVENTS = ["pointerdown", "pointermove", "keydown", "wheel", "touchstart"] as const;

export interface IdleCheck {
  /** Milliseconds since the Unix epoch, as `Date.now()` gives them. */
  readonly now: number;
  readonly lastActivity: number;
  /** When the previous check ran. */
  readonly lastCheck: number;
  /** The auto-lock delay, in milliseconds. */
  readonly limit: number;
  readonly mediaPlaying: boolean;
  /** Locking would make a running import fail. */
  readonly importRunning: boolean;
  /** A hidden page's timers are throttled, so only a visible page can tell sleep from that. */
  readonly visible: boolean;
}

/** The checks stopped for far longer than their interval: the computer slept or hibernated. */
export function clockJumped(check: IdleCheck): boolean {
  return (
    check.visible && check.now - check.lastCheck > CHECK_MILLISECONDS + CLOCK_JUMP_MILLISECONDS
  );
}

export function shouldLock(check: IdleCheck): boolean {
  if (check.importRunning) return false;
  if (clockJumped(check)) return true;
  if (check.mediaPlaying) return false;
  return check.now - check.lastActivity >= check.limit;
}

/** Calls `tick` every `milliseconds` until the returned function is called. */
export type Repeat = (tick: () => void, milliseconds: number) => () => void;

export interface IdleSources {
  readonly onIdle: () => Promise<void>;
  readonly onError: (error: unknown) => void;
  /** Tells the server the window is in use, so its own deadline does not lock the vault. */
  readonly onActive: () => void;
  readonly importRunning: () => boolean;
  readonly mediaPlaying: () => boolean;
  readonly visible: () => boolean;
  /** The auto-lock delay, in milliseconds. */
  readonly limit: () => number;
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
  private lastCheck: number;
  private lastHeartbeat: number;
  private cancel: (() => void) | null = null;

  public constructor(sources: IdleSources) {
    this.sources = sources;
    this.lastActivity = sources.now();
    this.lastCheck = this.lastActivity;
    this.lastHeartbeat = this.lastActivity;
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

  /** Starts after an unlock, which the server has just seen. */
  public start(): void {
    const now = this.sources.now();
    this.lastActivity = now;
    this.lastCheck = now;
    this.lastHeartbeat = now;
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
    if (this.cancel !== null) this.heartbeat(this.lastActivity);
  }

  private check(): void {
    const check: IdleCheck = {
      now: this.sources.now(),
      lastActivity: this.lastActivity,
      lastCheck: this.lastCheck,
      limit: this.sources.limit(),
      mediaPlaying: this.sources.mediaPlaying(),
      importRunning: this.sources.importRunning(),
      visible: this.sources.visible(),
    };
    this.lastCheck = check.now;
    if (shouldLock(check)) {
      this.lock();
      return;
    }
    // Media and imports count as activity, so the limit starts over once they end.
    if (check.mediaPlaying || check.importRunning) {
      this.lastActivity = check.now;
      this.heartbeat(check.now);
    }
  }

  private heartbeat(now: number): void {
    if (now - this.lastHeartbeat < HEARTBEAT_MILLISECONDS) return;
    this.lastHeartbeat = now;
    this.sources.onActive();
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
