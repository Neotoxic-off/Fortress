/** The auto-lock delays Settings offers, in minutes (src/config.rs holds the same list). */
export const AUTO_LOCK_MINUTES: readonly [1, 5, 15, 30] = [1, 5, 15, 30];
export type AutoLockMinutes = (typeof AUTO_LOCK_MINUTES)[number];
export const DEFAULT_AUTO_LOCK_MINUTES: AutoLockMinutes = 5;
export const MINUTE_MILLISECONDS: number = 60_000;

/** Compares wall-clock times, so a check after sleep or hibernation locks at once. */
export const CHECK_MILLISECONDS: number = 10_000;
/** How much later than planned a check may run before it means the computer slept. */
export const CLOCK_JUMP_MILLISECONDS: number = 30_000;
/** How often the page tells the server it is alive, on any screen (src/server.rs). */
export const HEARTBEAT_MILLISECONDS: number = 30_000;
const ACTIVITY_EVENTS: readonly ["pointerdown", "pointermove", "keydown", "wheel", "touchstart"] = [
  "pointerdown",
  "pointermove",
  "keydown",
  "wheel",
  "touchstart",
];

export interface IdleCheck {
  /** Milliseconds since the Unix epoch, as `Date.now()` gives them. */
  readonly now: number;
  readonly lastActivity: number;
  /** When the previous check ran, and whether the page was visible then. */
  readonly lastCheck: number;
  readonly lastCheckVisible: boolean;
  /** The auto-lock delay, in milliseconds. */
  readonly limit: number;
  readonly mediaPlaying: boolean;
  /** A job auto-lock must not cut short runs: a check, repair, re-key or share package. */
  readonly jobRunning: boolean;
  /** The user is at the PC being added. Unlike a job, it does not hide that the computer slept. */
  readonly addingPc: boolean;
  /** A hidden page's timers are throttled: only a page visible at both checks tells sleep apart. */
  readonly visible: boolean;
}

/** The checks stopped for far longer than their interval: the computer slept or hibernated. */
export function clockJumped(check: IdleCheck): boolean {
  const late: boolean = check.now - check.lastCheck > CHECK_MILLISECONDS + CLOCK_JUMP_MILLISECONDS;
  return late && check.visible && check.lastCheckVisible;
}

export function shouldLock(check: IdleCheck): boolean {
  if (check.jobRunning) return false;
  if (clockJumped(check)) return true;
  if (check.mediaPlaying || check.addingPc) return false;
  return check.now - check.lastActivity >= check.limit;
}

/** Calls `tick` every `milliseconds` until the returned function is called. */
export type Repeat = (tick: () => void, milliseconds: number) => () => void;

export interface IdleSources {
  readonly onIdle: () => Promise<void>;
  readonly onError: (error: unknown) => void;
  readonly jobRunning: () => boolean;
  readonly mediaPlaying: () => boolean;
  readonly addingPc: () => boolean;
  readonly visible: () => boolean;
  /** The auto-lock delay, in milliseconds. */
  readonly limit: () => number;
  readonly now: () => number;
  readonly repeat: Repeat;
}

export const repeatInWindow: Repeat = (tick: () => void, milliseconds: number): (() => void) => {
  const timer: number = window.setInterval(tick, milliseconds);
  return (): void => {
    window.clearInterval(timer);
  };
};

/**
 * Tells the server the window is alive, so its deadline locks only a hung or closed page. Runs on
 * every screen: the setup's recovery key shows with the vault unlocked and the idle timer stopped.
 */
export function startHeartbeat(beat: () => void, repeat: Repeat): () => void {
  return repeat(beat, HEARTBEAT_MILLISECONDS);
}

export function documentMediaPlaying(): boolean {
  const players: HTMLAudioElement[] = [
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
  private lastCheckVisible: boolean = false;
  private cancel: (() => void) | null = null;

  public constructor(sources: IdleSources) {
    this.sources = sources;
    this.lastActivity = sources.now();
    this.lastCheck = this.lastActivity;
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
    const now: number = this.sources.now();
    this.lastActivity = now;
    this.lastCheck = now;
    this.lastCheckVisible = this.sources.visible();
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
      lastCheck: this.lastCheck,
      lastCheckVisible: this.lastCheckVisible,
      limit: this.sources.limit(),
      mediaPlaying: this.sources.mediaPlaying(),
      jobRunning: this.sources.jobRunning(),
      addingPc: this.sources.addingPc(),
      visible: this.sources.visible(),
    };
    this.lastCheck = check.now;
    this.lastCheckVisible = check.visible;
    if (shouldLock(check)) {
      this.lock();
      return;
    }
    // Media and jobs count as activity, so the limit starts over once they end.
    if (check.mediaPlaying || check.jobRunning) this.lastActivity = check.now;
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
